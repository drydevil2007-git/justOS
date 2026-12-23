//! Writing NTFS: files changed, made longer or shorter, created, removed
//! and renamed, folders made and removed, as ntfs-3g does it on Linux.
//!
//! Only a volume Windows closed properly is written: version 3.1, not
//! marked dirty, not hibernated ("fast startup"), with nothing in its
//! journal ($LogFile). Its journal is then emptied (all 0xFF), which tells
//! Windows to start it afresh, and the volume is marked dirty from the
//! first change until it is synced, so that a crash in between has Windows
//! check it. Compressed files stay compressed (LZNT1, unit by unit),
//! sparse files sparse; a file whose attributes go on in other records
//! (an attribute list) is changed in the record that holds each one, and
//! data that no longer fits its record moves to one of its own. Encrypted
//! files stay read only, and so do folders with an attribute list.

use super::*;
use alloc::collections::{BTreeMap, BTreeSet};
use core::cmp::Ordering;
use justfs::{write_bytes, Clock, Kind};

const REC_MFTMIRR: u64 = 1;
const REC_LOGFILE: u64 = 2;
const AT_SECURITY: u32 = 0x50;
const AT_VOLUME_INFO: u32 = 0x70;
const FA_ARCHIVE: u32 = 0x20;
const NS_POSIX: u8 = 0;
const NS_WIN32: u8 = 1;
const NS_BOTH: u8 = 3;
/// Records handed out from here up (those below are kept for the volume).
const FIRST_FREE: u64 = 24;
/// Attribute flags of data justOS does not write: compressed, encrypted,
/// sparse.
const FLAGS_KEPT: u16 = 0x00FF | 0x4000 | 0x8000;
const FL_COMPRESSED: u16 = 0x00FF;
const FL_ENCRYPTED: u16 = 0x4000;
const FL_SPARSE: u16 = 0x8000;

/// What writing needs.
pub(crate) struct Rw {
    clock: &'static dyn Clock,
    /// Whether the volume is marked dirty (a change since the last sync).
    dirty: bool,
    log: Data,
    log_reset: bool,
    bitmap: Data,
    mirror: Data,
    /// Records copied in $MFTMirr.
    mirrored: u64,
    /// Where to look for free clusters next.
    hint: u64,
    /// Files whose size changed, for the copies of it in their names.
    sizes: BTreeSet<u64>,
}

/// One name in a folder's index: the file it names, with its sequence
/// number, and the copy of its $FILE_NAME.
#[derive(Clone)]
struct Key {
    rf: u64,
    key: Vec<u8>,
}

impl<D: BlockDevice> NtfsFs<D> {
    /// Whether the volume can be written, and what writing it needs.
    pub(crate) fn can_write(&mut self, clock: &'static dyn Clock) -> core::result::Result<Rw, &'static str> {
        if self.dev.read_only() {
            return Err("the disk is read only");
        }
        let vol = self.attrs(REC_VOLUME).map_err(|_| "its volume record cannot be read")?;
        let info = vol
            .iter()
            .find(|a| a.ty == AT_VOLUME_INFO)
            .and_then(|a| a.resident.clone())
            .ok_or("its volume information is missing")?;
        if info.len() < 0x0C || (info[8], info[9]) != (3, 1) {
            return Err("its NTFS version is not 3.1");
        }
        if le16(&info, 0x0A) & 1 != 0 {
            return Err("Windows did not close it properly (check it with chkdsk)");
        }
        if let Ok(e) = self.find(ROOT, "hiberfil.sys") {
            let mut head = [0u8; 4];
            if self.read(e, 0, &mut head).is_ok_and(|n| n == 4) {
                let h = head.to_ascii_lowercase();
                if &h == b"hibr" || &h == b"wake" {
                    return Err("Windows is hibernated on it (fast startup)");
                }
            }
        }
        let log = self.data(REC_LOGFILE, AT_DATA, &[]).map_err(|_| "its journal cannot be read")?;
        if !self.log_clean(&log) {
            return Err("its journal has work in it (Windows did not shut down fully)");
        }
        let bitmap = self.data(REC_BITMAP, AT_DATA, &[]).map_err(|_| "its cluster bitmap cannot be read")?;
        let mirror = self.data(REC_MFTMIRR, AT_DATA, &[]).map_err(|_| "its MFT mirror cannot be read")?;
        if bitmap.resident.is_some() || mirror.resident.is_some() || log.resident.is_some() {
            return Err("its own files are not laid out as expected");
        }
        let mirrored = (mirror.size / self.geo.record as u64).min(4);
        Ok(Rw { clock, dirty: false, log, log_reset: false, bitmap, mirror, mirrored, hint: 0, sizes: BTreeSet::new() })
    }

    /// Whether the journal is empty or says the volume is clean.
    fn log_clean(&mut self, log: &Data) -> bool {
        let mut head = vec![0u8; 4096];
        if self.read_data(u64::MAX, log, 0, &mut head).ok() != Some(head.len()) {
            return false;
        }
        let size = if &head[..4] == b"RSTR" {
            let s = le32(&head, 0x10) as usize;
            if (512..=65536).contains(&s) && s.is_power_of_two() {
                s
            } else {
                4096
            }
        } else {
            4096
        };
        let mut p0 = if size == head.len() {
            head
        } else {
            let mut b = vec![0u8; size];
            if self.read_data(u64::MAX, log, 0, &mut b).ok() != Some(size) {
                return false;
            }
            b
        };
        let mut p1 = vec![0u8; size];
        if self.read_data(u64::MAX, log, size as u64, &mut p1).ok() != Some(size) {
            return false;
        }
        if p0.iter().all(|&b| b == 0xFF) && p1.iter().all(|&b| b == 0xFF) {
            return true;
        }
        let parse = |page: &mut [u8]| -> Option<(u64, bool)> {
            fixup(page, b"RSTR").ok()?;
            let ra = le16(page, 0x18) as usize;
            if ra + 0x10 > page.len() {
                return None;
            }
            let lsn = le64(page, ra);
            let clean = le16(page, ra + 0x0C) == 0xFFFF || le16(page, ra + 0x0E) & 2 != 0;
            Some((lsn, clean))
        };
        match (parse(&mut p0), parse(&mut p1)) {
            (Some((l0, c0)), Some((l1, c1))) => {
                if l1 > l0 {
                    c1
                } else if l0 > l1 {
                    c0
                } else {
                    c0 && c1
                }
            }
            (Some((_, c)), None) | (None, Some((_, c))) => c,
            (None, None) => false,
        }
    }

    fn rw(&mut self) -> Result<&mut Rw> {
        self.rw.as_mut().ok_or(Error::ReadOnly)
    }

    /// NTFS time now.
    fn now(&self) -> u64 {
        const FROM_1601_TO_2000: u64 = 11_644_473_600 + 946_684_800;
        let s = self.rw.as_ref().map_or(0, |r| r.clock.now());
        (s + FROM_1601_TO_2000) * 10_000_000
    }

    /// Before the first change: the journal emptied, the volume marked
    /// dirty.
    fn begin(&mut self) -> Result<()> {
        let rw = self.rw()?;
        if rw.dirty {
            return Ok(());
        }
        if !rw.log_reset {
            let log = rw.log.clone();
            let ff = vec![0xFFu8; 64 * 1024];
            let mut at = 0;
            while at < log.size {
                let n = (log.size - at).min(ff.len() as u64) as usize;
                self.write_data(&log, at, &ff[..n])?;
                at += n as u64;
            }
            self.rw()?.log_reset = true;
        }
        self.set_volume_dirty(true)?;
        self.dev.flush()?;
        self.rw()?.dirty = true;
        Ok(())
    }

    fn set_volume_dirty(&mut self, on: bool) -> Result<()> {
        let mut rec = self.record(REC_VOLUME)?;
        let (at, _) = find_attr(&rec, AT_VOLUME_INFO, &[]).ok_or(Error::Corrupt)?;
        let v = at + le16(&rec, at + 0x14) as usize;
        let f = le16(&rec, v + 0x0A);
        put16(&mut rec, v + 0x0A, if on { f | 1 } else { f & !1 });
        self.put_record(REC_VOLUME, &rec)
    }

    /// Writes out what is pending and, with `durable`, has the device keep
    /// it and the volume marked clean.
    pub(crate) fn flush_rw(&mut self, durable: bool) -> Result<()> {
        if self.rw.is_none() {
            return Ok(());
        }
        self.flush_sizes()?;
        if !durable {
            return self.dev.write_back();
        }
        self.dev.flush()?;
        if self.rw()?.dirty {
            self.set_volume_dirty(false)?;
            self.dev.flush()?;
            self.rw()?.dirty = false;
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // Bytes, records, clusters

    /// Writes `buf` into the clusters of `d` from byte `off` (all of them
    /// allocated).
    fn write_data(&mut self, d: &Data, off: u64, buf: &[u8]) -> Result<()> {
        let cs = self.geo.cluster;
        let mut done = 0;
        while done < buf.len() {
            let at = off + done as u64;
            let vcn = at / cs;
            let within = at % cs;
            let r = find_run(&d.runs, vcn).ok_or(Error::Corrupt)?;
            let lcn = r.lcn.ok_or(Error::Corrupt)? + (vcn - r.vcn);
            let left = (r.vcn + r.len - vcn) * cs - within;
            let k = left.min((buf.len() - done) as u64) as usize;
            if lcn + (within + k as u64).div_ceil(cs) > self.geo.clusters {
                return Err(Error::Corrupt);
            }
            write_bytes(&mut self.dev, lcn * cs + within, &buf[done..done + k])?;
            done += k;
        }
        Ok(())
    }

    fn zero_data(&mut self, d: &Data, from: u64, to: u64) -> Result<()> {
        let zeros = vec![0u8; 64 * 1024];
        let mut at = from;
        while at < to {
            let n = (to - at).min(zeros.len() as u64) as usize;
            self.write_data(d, at, &zeros[..n])?;
            at += n as u64;
        }
        Ok(())
    }

    /// Writes record `n` (its update sequence applied), and its copy in
    /// $MFTMirr for the first ones.
    fn put_record(&mut self, n: u64, rec: &[u8]) -> Result<()> {
        let mut b = rec.to_vec();
        protect(&mut b);
        let at = n * self.geo.record as u64;
        let mft = core::mem::take(&mut self.mft);
        let r = self.write_data(&mft, at, &b);
        self.mft = mft;
        r?;
        let rw = self.rw()?;
        if n < rw.mirrored {
            let m = rw.mirror.clone();
            self.write_data(&m, at, &b)?;
        }
        self.infos.remove(&n);
        self.last = None;
        self.unit = None;
        Ok(())
    }

    /// The reference to file `n`: its number and sequence number.
    fn ref_of(&mut self, n: u64) -> Result<u64> {
        let rec = self.record(n)?;
        Ok(n | (le16(&rec, 0x10) as u64) << 48)
    }

    /// A record of a file, to change: never one whose attributes spill
    /// into others.
    fn own_record(&mut self, n: u64) -> Result<Vec<u8>> {
        let rec = self.record(n)?;
        if le64(&rec, 0x20) & REF_MASK != 0 || find_attr(&rec, AT_LIST, &[]).is_some() {
            return Err(Error::ReadOnly);
        }
        Ok(rec)
    }

    /// The base record of file `n`, to change: its attributes may go on
    /// in records its attribute list names.
    fn base_record(&mut self, n: u64) -> Result<Vec<u8>> {
        let rec = self.record(n)?;
        if le64(&rec, 0x20) & REF_MASK != 0 {
            return Err(Error::ReadOnly);
        }
        Ok(rec)
    }

    /// Record `r` extending file `n` (or `n` itself), to change.
    fn record_of(&mut self, n: u64, r: u64) -> Result<Vec<u8>> {
        if r == n {
            return self.base_record(n);
        }
        let rec = self.record(r)?;
        if le64(&rec, 0x20) & REF_MASK != n || le16(&rec, 0x16) & 1 == 0 {
            return Err(Error::Corrupt);
        }
        Ok(rec)
    }

    /// The attribute list of file `n`, when it has one.
    fn attr_list(&mut self, n: u64) -> Result<Option<Vec<ListEntry>>> {
        let rec = self.base_record(n)?;
        let Some((at, len)) = find_attr(&rec, AT_LIST, &[]) else { return Ok(None) };
        let a = parse_attr(&rec[at..at + len])?;
        let raw = match a.resident {
            Some(v) => v,
            None => {
                let d = Data { runs: a.runs, size: a.size, init: a.init, ..Data::default() };
                self.read_all_data(&d)?
            }
        };
        let mut out = Vec::new();
        let mut i = 0;
        while i + 0x1A <= raw.len() {
            let len = le16(&raw, i + 4) as usize;
            if len < 0x1A || i + len > raw.len() {
                break;
            }
            let (nl, no) = (raw[i + 6] as usize, raw[i + 7] as usize);
            let name = raw.get(i + no..i + no + 2 * nl).ok_or(Error::Corrupt)?;
            out.push(ListEntry {
                ty: le32(&raw, i),
                name: name.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect(),
                vcn: le64(&raw, i + 8),
                rf: le64(&raw, i + 0x10),
                id: le16(&raw, i + 0x18),
            });
            i += len;
        }
        Ok(Some(out))
    }

    /// Writes the attribute list of file `n` anew.
    fn put_list(&mut self, n: u64, list: &[ListEntry]) -> Result<()> {
        let mut raw = Vec::new();
        for e in list {
            let len = align8(0x1A + 2 * e.name.len());
            let mut b = vec![0u8; len];
            put32(&mut b, 0, e.ty);
            put16(&mut b, 4, len as u16);
            b[6] = e.name.len() as u8;
            b[7] = 0x1A;
            put64(&mut b, 8, e.vcn);
            put64(&mut b, 0x10, e.rf);
            put16(&mut b, 0x18, e.id);
            for (k, u) in e.name.iter().enumerate() {
                put16(&mut b, 0x1A + 2 * k, *u);
            }
            raw.extend_from_slice(&b);
        }
        self.set_value(n, AT_LIST, &[], &raw)
    }

    /// The records file `n` takes: its own, then those its list names.
    fn records_of(&mut self, n: u64) -> Result<Vec<u64>> {
        let mut v = vec![n];
        for e in self.attr_list(n)?.unwrap_or_default() {
            let r = e.rf & REF_MASK;
            if !v.contains(&r) {
                v.push(r);
            }
        }
        Ok(v)
    }

    /// `n` free clusters, near `near` if it can: their runs (cluster,
    /// count).
    fn alloc_clusters(&mut self, n: u64, near: Option<u64>) -> Result<Vec<(u64, u64)>> {
        if n == 0 {
            return Ok(Vec::new());
        }
        if n > self.free {
            return Err(Error::NoSpace);
        }
        let total = self.geo.clusters;
        let bm = self.rw()?.bitmap.clone();
        let start = near.unwrap_or(self.rw()?.hint).min(total.saturating_sub(1));
        let mut got: Vec<(u64, u64)> = Vec::new();
        let mut need = n;
        let mut buf = vec![0u8; 4096];
        // From `start` to the end, then from the start up to it.
        for (from, to) in [(start, total), (0, start)] {
            let mut pos = from;
            while pos < to && need > 0 {
                let byte0 = pos / 8;
                let bytes = (total.div_ceil(8) - byte0).min(buf.len() as u64) as usize;
                self.read_data(u64::MAX, &bm, byte0, &mut buf[..bytes])?;
                let end = (byte0 * 8 + bytes as u64 * 8).min(to);
                let mut changed = false;
                let mut c = pos;
                while c < end && need > 0 {
                    let i = (c - byte0 * 8) as usize;
                    if i % 8 == 0 && buf[i / 8] == 0xFF && c + 8 <= end {
                        c += 8;
                        continue;
                    }
                    if buf[i / 8] & (1 << (i % 8)) == 0 {
                        buf[i / 8] |= 1 << (i % 8);
                        changed = true;
                        need -= 1;
                        match got.last_mut() {
                            Some((l, k)) if *l + *k == c => *k += 1,
                            _ => got.push((c, 1)),
                        }
                    }
                    c += 1;
                }
                if changed {
                    self.write_data(&bm, byte0, &buf[..bytes])?;
                }
                pos = c;
            }
        }
        if need > 0 {
            // The count of free clusters was wrong: give back what was taken.
            let runs: Vec<Run> = got.iter().map(|&(l, k)| Run { vcn: 0, len: k, lcn: Some(l) }).collect();
            self.free = self.free.saturating_sub(n - need);
            self.free_clusters(&runs)?;
            return Err(Error::NoSpace);
        }
        self.free -= n;
        if let Some(&(l, k)) = got.last() {
            self.rw()?.hint = l + k;
        }
        Ok(got)
    }

    fn free_clusters(&mut self, runs: &[Run]) -> Result<()> {
        let bm = self.rw()?.bitmap.clone();
        let total = self.geo.clusters;
        let mut buf = vec![0u8; 4096];
        for r in runs {
            let Some(l) = r.lcn else { continue };
            let end = (l + r.len).min(total);
            let mut c = l;
            while c < end {
                let byte0 = c / 8;
                let bytes = (total.div_ceil(8) - byte0).min(buf.len() as u64) as usize;
                self.read_data(u64::MAX, &bm, byte0, &mut buf[..bytes])?;
                let stop = (byte0 * 8 + bytes as u64 * 8).min(end);
                while c < stop {
                    let i = (c - byte0 * 8) as usize;
                    if buf[i / 8] & (1 << (i % 8)) != 0 {
                        buf[i / 8] &= !(1 << (i % 8));
                        self.free += 1;
                    }
                    c += 1;
                }
                self.write_data(&bm, byte0, &buf[..bytes])?;
            }
        }
        Ok(())
    }

    /// Makes `runs` `clusters` long: more clusters at their end, or those
    /// past it freed.
    fn resize_runs(&mut self, runs: &mut Vec<Run>, clusters: u64) -> Result<()> {
        let have = runs.last().map_or(0, |r| r.vcn + r.len);
        if clusters > have {
            let near = runs.last().and_then(|r| r.lcn.map(|l| l + r.len));
            let got = self.alloc_clusters(clusters - have, near)?;
            let mut vcn = have;
            for (l, n) in got {
                push_run(runs, vcn, l, n);
                vcn += n;
            }
        } else if clusters < have {
            let mut gone = Vec::new();
            while let Some(r) = runs.last_mut() {
                if r.vcn >= clusters {
                    gone.push(runs.pop().unwrap());
                    continue;
                }
                if r.vcn + r.len > clusters {
                    let cut = r.vcn + r.len - clusters;
                    gone.push(Run { vcn: clusters, len: cut, lcn: r.lcn.map(|l| l + r.len - cut) });
                    r.len -= cut;
                }
                break;
            }
            self.free_clusters(&gone)?;
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // The MFT

    /// A free record, marked in use in the MFT's bitmap: its number and
    /// sequence number.
    fn new_record(&mut self) -> Result<(u64, u16)> {
        for _ in 0..2 {
            let rec0 = self.record(REC_MFT)?;
            let (at, len) = find_attr(&rec0, AT_BITMAP, &[]).ok_or(Error::Corrupt)?;
            let bm = parse_attr(&rec0[at..at + len])?;
            let count = self.mft.size / self.geo.record as u64;
            let bytes = count.div_ceil(8).min(bm.size);
            let data = Data { resident: bm.resident.clone(), runs: bm.runs.clone(), size: bm.size, init: bm.init, ..Data::default() };
            let mut buf = vec![0u8; 4096];
            let mut byte0 = FIRST_FREE / 8;
            while byte0 < bytes {
                let k = (bytes - byte0).min(buf.len() as u64) as usize;
                self.read_data(u64::MAX, &data, byte0, &mut buf[..k])?;
                for (i, b) in buf[..k].iter().enumerate() {
                    if *b == 0xFF {
                        continue;
                    }
                    for j in 0..8 {
                        let n = (byte0 + i as u64) * 8 + j;
                        if b & (1 << j) != 0 || n >= count || n < FIRST_FREE {
                            continue;
                        }
                        // Its old sequence number, if it was used.
                        let mut raw = vec![0u8; self.geo.record];
                        let mft = core::mem::take(&mut self.mft);
                        let r = self.read_data(u64::MAX, &mft, n * self.geo.record as u64, &mut raw);
                        self.mft = mft;
                        r?;
                        let seq = if fixup(&mut raw, b"FILE").is_ok() {
                            if le16(&raw, 0x16) & 1 != 0 {
                                continue; // in use after all
                            }
                            le16(&raw, 0x10)
                        } else {
                            0
                        };
                        self.set_mft_bit(n, true)?;
                        return Ok((n, if seq == 0 { 1 } else { seq }));
                    }
                }
                byte0 += k as u64;
            }
            self.grow_mft()?;
        }
        Err(Error::NoNodes)
    }

    fn set_mft_bit(&mut self, n: u64, on: bool) -> Result<()> {
        let mut rec0 = self.record(REC_MFT)?;
        let (at, len) = find_attr(&rec0, AT_BITMAP, &[]).ok_or(Error::Corrupt)?;
        let bm = parse_attr(&rec0[at..at + len])?;
        let byte = n / 8;
        let mask = 1u8 << (n % 8);
        if let Some(mut v) = bm.resident {
            let b = v.get_mut(byte as usize).ok_or(Error::Corrupt)?;
            *b = if on { *b | mask } else { *b & !mask };
            let mut a = resident(AT_BITMAP, &[], &v, false);
            replace_attr(&mut rec0, at, &mut a)?;
            return self.put_record(REC_MFT, &rec0);
        }
        if byte >= bm.init {
            return Err(Error::Corrupt);
        }
        let d = Data { runs: bm.runs, size: bm.size, init: bm.init, ..Data::default() };
        let mut b = [0u8; 1];
        self.read_data(u64::MAX, &d, byte, &mut b)?;
        b[0] = if on { b[0] | mask } else { b[0] & !mask };
        self.write_data(&d, byte, &b)
    }

    /// More records at the end of the MFT, and bits for them.
    fn grow_mft(&mut self) -> Result<()> {
        let rs = self.geo.record as u64;
        let cs = self.geo.cluster;
        let mut rec0 = self.own_record(REC_MFT).map_err(|_| Error::NoNodes)?;
        let (at, len) = find_attr(&rec0, AT_DATA, &[]).ok_or(Error::Corrupt)?;
        let a = parse_attr(&rec0[at..at + len])?;
        if a.resident.is_some() || a.flags & FLAGS_KEPT != 0 {
            return Err(Error::Corrupt);
        }
        let old = a.size / rs;
        let add = (64 * rs).div_ceil(cs) * cs;
        let size = a.size + add;
        let mut runs = a.runs.clone();
        let clusters = size.div_ceil(cs);
        self.resize_runs(&mut runs, clusters)?;
        let d = Data { runs: runs.clone(), size, init: size, ..Data::default() };
        for n in old..size / rs {
            let mut b = blank_record(self.geo.record, n, 0);
            protect(&mut b);
            self.write_data(&d, n * rs, &b)?;
        }
        let mut na = nonresident(AT_DATA, &[], &runs, clusters, cs, size, size);
        if replace_attr(&mut rec0, at, &mut na).is_err() {
            self.resize_runs(&mut runs, a.runs.last().map_or(0, |r| r.vcn + r.len))?;
            return Err(Error::NoNodes);
        }
        self.put_record(REC_MFT, &rec0)?;
        self.mft = d;
        // Bits for the new records.
        let need = (size / rs).div_ceil(64) * 8;
        let rec0 = self.record(REC_MFT)?;
        let (at, len) = find_attr(&rec0, AT_BITMAP, &[]).ok_or(Error::Corrupt)?;
        let bm = parse_attr(&rec0[at..at + len])?;
        if bm.size < need {
            let mut v = match &bm.resident {
                Some(v) => v.clone(),
                None => {
                    let d = Data { runs: bm.runs.clone(), size: bm.size, init: bm.init, ..Data::default() };
                    self.read_all_data(&d)?
                }
            };
            v.resize(need as usize, 0);
            self.set_value(REC_MFT, AT_BITMAP, &[], &v)?;
        }
        Ok(())
    }

    /// Sets the whole value of attribute `ty` `name` of record `n`:
    /// resident while it fits, else in clusters.
    fn set_value(&mut self, n: u64, ty: u32, name: &[u16], v: &[u8]) -> Result<()> {
        let cs = self.geo.cluster;
        let mut rec = self.base_record(n)?;
        let found = find_attr(&rec, ty, name);
        let old = match found {
            Some((at, len)) => Some(parse_attr(&rec[at..at + len])?),
            None => None,
        };
        if old.as_ref().is_none_or(|a| a.resident.is_some()) {
            let mut a = resident(ty, name, v, false);
            let fits = match found {
                Some((at, _)) => replace_attr(&mut rec, at, &mut a).is_ok(),
                None => insert_attr(&mut rec, &mut a).is_ok(),
            };
            if fits {
                return self.put_record(n, &rec);
            }
        }
        let mut runs = old.map(|a| a.runs).unwrap_or_default();
        let clusters = (v.len() as u64).div_ceil(cs);
        self.resize_runs(&mut runs, clusters)?;
        let d = Data { runs: runs.clone(), size: v.len() as u64, init: v.len() as u64, ..Data::default() };
        let mut padded = v.to_vec();
        padded.resize((clusters * cs) as usize, 0);
        self.write_data(&d, 0, &padded)?;
        let mut a = nonresident(ty, name, &runs, clusters, cs, v.len() as u64, v.len() as u64);
        match found {
            Some((at, _)) => replace_attr(&mut rec, at, &mut a)?,
            None => insert_attr(&mut rec, &mut a)?,
        }
        self.put_record(n, &rec)
    }

    // ------------------------------------------------------------------
    // File data

    /// Writes `buf` at `off` of file `n`, or with `truncate` sets its size.
    pub(crate) fn change(&mut self, n: u64, off: u64, buf: &[u8], truncate: Option<u64>) -> Result<usize> {
        if self.info(n)?.dir {
            return Err(Error::IsDir);
        }
        if n < FIRST_USER {
            return Err(Error::ReadOnly);
        }
        if buf.is_empty() && truncate.is_none() {
            return Ok(0);
        }
        self.begin()?;
        let cs = self.geo.cluster;
        let now = self.now();
        // The record that holds the data: with an attribute list, maybe
        // not the file's own.
        let mut holder = n;
        if let Some(list) = self.attr_list(n)? {
            let pieces: Vec<&ListEntry> = list.iter().filter(|e| e.ty == AT_DATA && e.name.is_empty()).collect();
            match pieces.len() {
                0 => return Err(Error::TooFragmented),
                1 => holder = pieces[0].rf & REF_MASK,
                _ => return self.change_in_place(n, &list, off, buf, truncate),
            }
        }
        let mut rec = self.record_of(n, holder)?;
        let (at, len) = match find_attr(&rec, AT_DATA, &[]) {
            Some(f) => f,
            None => {
                let mut a = resident(AT_DATA, &[], &[], false);
                insert_attr(&mut rec, &mut a)?;
                find_attr(&rec, AT_DATA, &[]).ok_or(Error::Corrupt)?
            }
        };
        let a = parse_attr(&rec[at..at + len])?;
        // Encrypted data stays as it is; so does compression in a form not
        // known.
        if a.flags & FL_ENCRYPTED != 0 || (a.resident.is_none() && a.flags & FL_COMPRESSED != 0 && a.unit == 0) {
            return Err(Error::ReadOnly);
        }
        let end = off.checked_add(buf.len() as u64).ok_or(Error::NoSpace)?;
        let size = truncate.unwrap_or(a.size.max(end));
        let mut gone_clusters: Vec<Run> = Vec::new();
        if let Some(mut v) = a.resident.clone() {
            if size > usize::MAX as u64 / 2 {
                return Err(Error::NoSpace);
            }
            v.resize(size as usize, 0);
            if !buf.is_empty() {
                v[off as usize..end as usize].copy_from_slice(buf);
            }
            let mut na = resident(AT_DATA, &[], &v, false);
            let fits = replace_attr(&mut rec, at, &mut na).is_ok();
            if !fits && a.flags & (FL_COMPRESSED | FL_SPARSE) != 0 {
                // Too big for the record, and compressed or sparse: an empty
                // attribute of that kind, then all the bytes into it.
                let compressed = a.flags & FL_COMPRESSED != 0 && cs <= 4096;
                let flags = if compressed { a.flags & (FL_COMPRESSED | FL_SPARSE) } else { FL_SPARSE };
                let mut na = nonresident_with(AT_DATA, &[], &[], 0, cs, 0, 0, flags, if compressed { 4 } else { 0 });
                replace_attr(&mut rec, at, &mut na)?;
                self.put_record(holder, &rec)?;
                self.change(n, 0, &v, Some(size))?;
                return Ok(buf.len());
            } else if !fits {
                // Too big for the record: into clusters.
                let clusters = size.div_ceil(cs);
                let mut runs = Vec::new();
                self.resize_runs(&mut runs, clusters)?;
                let d = Data { runs: runs.clone(), size, init: size, ..Data::default() };
                v.resize((clusters * cs) as usize, 0);
                self.write_data(&d, 0, &v)?;
                let mut na = nonresident(AT_DATA, &[], &runs, clusters, cs, size, size);
                if let Err(e) = self.fit_data(n, holder, &mut rec, at, &mut na) {
                    self.resize_runs(&mut runs, 0)?;
                    return Err(e);
                }
            }
        } else if a.flags & (FL_COMPRESSED | FL_SPARSE) != 0 {
            let cu = le16(&rec, at + 0x22);
            let (mut na, taken, gone) = if a.flags & FL_COMPRESSED != 0 {
                self.change_compressed(&a, cu, off, buf, size, truncate.is_some())?
            } else {
                self.change_sparse(&a, cu, off, buf, size, truncate.is_some())?
            };
            if let Err(e) = self.fit_data(n, holder, &mut rec, at, &mut na) {
                self.free_clusters(&taken)?;
                return Err(e);
            }
            gone_clusters = gone;
        } else {
            let mut runs = a.runs.clone();
            let have = runs.last().map_or(0, |r| r.vcn + r.len);
            let need = size.div_ceil(cs);
            if need > have {
                self.resize_runs(&mut runs, need)?;
            } else if need < have && truncate.is_some() {
                gone_clusters = stored_in(&runs, need, have - need);
                cut_runs(&mut runs, need);
            }
            let clusters = runs.last().map_or(0, |r| r.vcn + r.len);
            let d = Data { runs: runs.clone(), size, init: a.init, ..Data::default() };
            let mut init = a.init.min(size);
            if !buf.is_empty() {
                if off > init {
                    self.zero_data(&d, init, off)?;
                }
                self.write_data(&d, off, buf)?;
                init = init.max(end);
            }
            let mut na = nonresident(AT_DATA, &[], &runs, clusters, cs, size, init);
            if let Err(e) = self.fit_data(n, holder, &mut rec, at, &mut na) {
                if need > have {
                    self.resize_runs(&mut runs, have)?;
                }
                return Err(e);
            }
        }
        touch(&mut rec, now);
        self.put_record(holder, &rec)?;
        if !gone_clusters.is_empty() {
            self.free_clusters(&gone_clusters)?;
        }
        if holder != n {
            let mut base = self.base_record(n)?;
            touch(&mut base, now);
            self.put_record(n, &base)?;
        }
        if size != a.size || truncate.is_some() {
            self.rw()?.sizes.insert(n);
        }
        Ok(buf.len())
    }

    /// Compressed data changed: each compression unit touched read as the
    /// file reads it, changed, and stored again, compressed when that
    /// saves clusters, as a hole when all zeros. The new attribute, the
    /// clusters taken and those to free once it is in its record.
    #[allow(clippy::type_complexity)]
    fn change_compressed(&mut self, a: &Attr, cu: u16, off: u64, buf: &[u8], size: u64, truncating: bool) -> Result<(Vec<u8>, Vec<Run>, Vec<Run>)> {
        let cs = self.geo.cluster;
        let u = a.unit;
        let ub = u * cs;
        let old = Data { runs: a.runs.clone(), size: a.size, init: a.init.min(a.size), unit: u, ..Data::default() };
        let mut runs = a.runs.clone();
        let have = span(&runs);
        let need = size.div_ceil(ub) * u;
        let end = off + buf.len() as u64;
        let mut units = BTreeSet::new();
        if !buf.is_empty() {
            units.extend(off / ub..=(end - 1) / ub);
        }
        // Stored bytes the file did not read (past what was written of
        // it) and now would: written again, as zeros.
        let stale_to = size.min(have * cs);
        if old.init < stale_to {
            for x in old.init / ub..stale_to.div_ceil(ub) {
                if !stored_in(&runs, x * u, u).is_empty() {
                    units.insert(x);
                }
            }
        }
        // The unit the new end cuts: zeros after it.
        if truncating && size < a.size && size % ub != 0 && !stored_in(&runs, size / ub * u, u).is_empty() {
            units.insert(size / ub);
        }
        units.retain(|&x| x * ub < size);
        let mut gone = Vec::new();
        if need > have {
            splice(&mut runs, have, need - have, None);
        } else if need < have {
            gone.extend(stored_in(&runs, need, have - need));
            cut_runs(&mut runs, need);
        }
        let mut taken: Vec<Run> = Vec::new();
        let mut near = runs.iter().rev().find_map(|r| r.lcn.map(|l| l + r.len));
        let mut step = |fs: &mut Self, x: u64, runs: &mut Vec<Run>, taken: &mut Vec<Run>, gone: &mut Vec<Run>| -> Result<()> {
            let mut v = vec![0u8; ub as usize];
            fs.read_data(u64::MAX, &old, x * ub, &mut v)?;
            let (from, to) = (off.max(x * ub), end.min((x + 1) * ub));
            if from < to {
                v[(from - x * ub) as usize..(to - x * ub) as usize].copy_from_slice(&buf[(from - off) as usize..(to - off) as usize]);
            }
            if size < (x + 1) * ub {
                v[(size - x * ub) as usize..].fill(0);
            }
            gone.extend(stored_in(runs, x * u, u));
            splice(runs, x * u, u, None);
            if v.iter().all(|&b| b == 0) {
                return Ok(());
            }
            let packed = lznt1_pack(&v);
            let mut bytes = if (packed.len() as u64).div_ceil(cs) < u { packed } else { v };
            let c = (bytes.len() as u64).div_ceil(cs);
            bytes.resize((c * cs) as usize, 0);
            let got = fs.alloc_clusters(c, near)?;
            let (mut vcn, mut done) = (x * u, 0usize);
            for (l, k) in got {
                taken.push(Run { vcn, len: k, lcn: Some(l) });
                write_bytes(&mut fs.dev, l * cs, &bytes[done..done + (k * cs) as usize])?;
                splice(runs, vcn, k, Some(l));
                near = Some(l + k);
                vcn += k;
                done += (k * cs) as usize;
            }
            Ok(())
        };
        for x in units {
            if let Err(e) = step(self, x, &mut runs, &mut taken, &mut gone) {
                self.free_clusters(&taken)?;
                return Err(e);
            }
        }
        let na = nonresident_with(AT_DATA, &[], &runs, need, cs, size, size, a.flags, cu);
        Ok((na, taken, gone))
    }

    /// Sparse data changed: holes the write falls on get clusters, the rest
    /// is as for any file.
    #[allow(clippy::type_complexity)]
    fn change_sparse(&mut self, a: &Attr, cu: u16, off: u64, buf: &[u8], size: u64, truncating: bool) -> Result<(Vec<u8>, Vec<Run>, Vec<Run>)> {
        let cs = self.geo.cluster;
        let mut runs = a.runs.clone();
        let have = span(&runs);
        let need = size.div_ceil(cs);
        let mut gone = Vec::new();
        let mut taken = Vec::new();
        if need > have {
            splice(&mut runs, have, need - have, None);
        } else if need < have && truncating {
            gone.extend(stored_in(&runs, need, have - need));
            cut_runs(&mut runs, need);
        }
        let mut init = a.init.min(size);
        if !buf.is_empty() {
            let end = off + buf.len() as u64;
            let (first, last) = (off / cs, (end - 1) / cs);
            // What was past the written part reads as zeros: so it is.
            if off > init {
                self.zero_stored(&runs, init, off)?;
            }
            let mut holes: Vec<(u64, u64)> = Vec::new();
            let mut vcn = first;
            while vcn <= last {
                match find_run(&runs, vcn) {
                    Some(r) if r.lcn.is_some() => vcn = r.vcn + r.len,
                    Some(r) => {
                        let k = (r.vcn + r.len).min(last + 1) - vcn;
                        holes.push((vcn, k));
                        vcn += k;
                    }
                    None => return Err(Error::Corrupt),
                }
            }
            let total: u64 = holes.iter().map(|h| h.1).sum();
            let near = runs.iter().rev().find_map(|r| r.lcn.map(|l| l + r.len));
            let got = self.alloc_clusters(total, near)?;
            let mut got = got.into_iter();
            let mut piece = got.next();
            for (mut v, mut k) in holes {
                while k > 0 {
                    let Some((l, n)) = piece else { return Err(Error::Corrupt) };
                    let m = n.min(k);
                    splice(&mut runs, v, m, Some(l));
                    taken.push(Run { vcn: v, len: m, lcn: Some(l) });
                    // A new cluster the write covers only in part: zeros first.
                    for c in [first, last] {
                        if c >= v && c < v + m {
                            write_bytes(&mut self.dev, (l + c - v) * cs, &vec![0u8; cs as usize])?;
                        }
                    }
                    piece = if m == n { got.next() } else { Some((l + m, n - m)) };
                    v += m;
                    k -= m;
                }
            }
            let d = Data { runs: runs.clone(), size, init: size, ..Data::default() };
            if let Err(e) = self.write_data(&d, off, buf) {
                self.free_clusters(&taken)?;
                return Err(e);
            }
            init = init.max(end);
        }
        let na = nonresident_with(AT_DATA, &[], &runs, span(&runs), cs, size, init, a.flags, cu);
        Ok((na, taken, gone))
    }

    /// Zeros over the stored clusters of `runs` from byte `from` to `to`
    /// (holes are zeros already).
    fn zero_stored(&mut self, runs: &[Run], from: u64, to: u64) -> Result<()> {
        let cs = self.geo.cluster;
        let mut at = from;
        while at < to {
            let r = *find_run(runs, at / cs).ok_or(Error::Corrupt)?;
            let stop = ((r.vcn + r.len) * cs).min(to);
            if r.lcn.is_some() {
                let d = Data { runs: vec![r], size: stop, init: stop, ..Data::default() };
                self.zero_data(&d, at, stop)?;
            }
            at = stop;
        }
        Ok(())
    }

    /// Puts the new $DATA `na` in the place of the one at `at` of `rec`
    /// (record `holder` of file `n`). When the file's own record has no
    /// room, the data moves to a record of its own, which the file's
    /// attribute list (made if need be) names; `rec` is then read again.
    fn fit_data(&mut self, n: u64, holder: u64, rec: &mut Vec<u8>, at: usize, na: &mut [u8]) -> Result<()> {
        match replace_attr(rec, at, na) {
            Err(Error::NoSpace) if holder == n => {}
            Err(Error::NoSpace) => return Err(Error::TooFragmented),
            r => return r,
        }
        let rs = self.geo.record;
        let mut list = match self.attr_list(n)? {
            Some(l) => l,
            None => {
                // A list of what the record holds.
                let mut l = Vec::new();
                let mut p = le16(rec, 0x14) as usize;
                while p + 8 <= rec.len() && le32(rec, p) != AT_END {
                    let len = le32(rec, p + 4) as usize;
                    if len == 0 {
                        return Err(Error::Corrupt);
                    }
                    l.push(ListEntry {
                        ty: le32(rec, p),
                        name: attr_name(&rec[p..]),
                        vcn: if rec[p + 8] != 0 { le64(rec, p + 0x10) } else { 0 },
                        rf: n | (le16(rec, 0x10) as u64) << 48,
                        id: le16(rec, p + 0x0E),
                    });
                    p += len;
                }
                l
            }
        };
        // Room for the list once the data is out?
        let had_list = find_attr(rec, AT_LIST, &[]).is_some();
        let list_len = 0x18 + list.iter().map(|e| align8(0x1A + 2 * e.name.len())).sum::<usize>();
        let free = rs - le32(rec, 0x18) as usize + le32(rec, at + 4) as usize;
        if !had_list && free < list_len.min(0x50) + 8 {
            return Err(Error::TooFragmented);
        }
        let (r, seq) = self.new_record()?;
        let mut ext = blank_record(rs, r, seq);
        put64(&mut ext, 0x20, n | (le16(rec, 0x10) as u64) << 48);
        put16(&mut ext, 0x16, 1);
        if insert_attr(&mut ext, na).is_err() {
            self.set_mft_bit(r, false)?;
            return Err(Error::TooFragmented);
        }
        self.put_record(r, &ext)?;
        remove_attr(rec, at);
        let now = self.now();
        touch(rec, now);
        self.put_record(n, rec)?;
        let e = ListEntry { ty: AT_DATA, name: Vec::new(), vcn: 0, rf: r | (seq as u64) << 48, id: le16(na, 0x0E) };
        match list.iter().position(|x| x.ty == AT_DATA && x.name.is_empty()) {
            Some(i) => list[i] = e,
            None => {
                let i = list.iter().position(|x| x.ty > AT_DATA).unwrap_or(list.len());
                list.insert(i, e);
            }
        }
        self.put_list(n, &list)?;
        *rec = self.base_record(n)?;
        Ok(())
    }

    /// A file whose data is in pieces over several records: changed only
    /// within the clusters it has (no runs change), its sizes in the
    /// first piece.
    fn change_in_place(&mut self, n: u64, list: &[ListEntry], off: u64, buf: &[u8], truncate: Option<u64>) -> Result<usize> {
        let cs = self.geo.cluster;
        let d = self.data(n, AT_DATA, &[])?;
        let first = list.iter().find(|e| e.ty == AT_DATA && e.name.is_empty() && e.vcn == 0).ok_or(Error::Corrupt)?;
        let holder = first.rf & REF_MASK;
        let mut rec = self.record_of(n, holder)?;
        let (at, len) = find_attr(&rec, AT_DATA, &[]).ok_or(Error::Corrupt)?;
        let a = parse_attr(&rec[at..at + len])?;
        if a.flags != 0 || d.unit != 0 || d.runs.iter().any(|r| r.lcn.is_none()) {
            return Err(Error::ReadOnly);
        }
        let end = off.checked_add(buf.len() as u64).ok_or(Error::NoSpace)?;
        let size = truncate.unwrap_or(d.size.max(end));
        if size.div_ceil(cs) > span(&d.runs) {
            return Err(Error::TooFragmented);
        }
        let mut init = d.init.min(size);
        if !buf.is_empty() {
            if off > init {
                self.zero_data(&d, init, off)?;
            }
            self.write_data(&d, off, buf)?;
            init = init.max(end);
        }
        put64(&mut rec, at + 0x30, size);
        put64(&mut rec, at + 0x38, init);
        self.put_record(holder, &rec)?;
        let now = self.now();
        let mut base = self.base_record(n)?;
        touch(&mut base, now);
        self.put_record(n, &base)?;
        if size != d.size || truncate.is_some() {
            self.rw()?.sizes.insert(n);
        }
        Ok(buf.len())
    }

    /// The sizes in the names of files whose size changed (folders show
    /// them as Windows lists them).
    fn flush_sizes(&mut self) -> Result<()> {
        let files = core::mem::take(&mut self.rw()?.sizes);
        let mut by_dir: BTreeMap<u64, Vec<(u64, u64, u64)>> = BTreeMap::new();
        for n in files {
            let Ok(records) = self.records_of(n) else { continue };
            let (alloc, size) = match self.data(n, AT_DATA, &[]) {
                Ok(d) => match &d.resident {
                    Some(v) => (align8(v.len()) as u64, d.size),
                    None => (span(&d.runs) * self.geo.cluster, d.size),
                },
                Err(_) => (0, 0),
            };
            for r in records {
                let Ok(mut rec) = self.record_of(n, r) else { continue };
                let mut changed = false;
                let mut at = le16(&rec, 0x14) as usize;
                while at + 8 <= rec.len() && le32(&rec, at) != AT_END {
                    let len = le32(&rec, at + 4) as usize;
                    if len == 0 {
                        break;
                    }
                    if le32(&rec, at) == AT_FILE_NAME && at + 0x16 <= rec.len() && rec[at + 8] == 0 {
                        let v = at + le16(&rec, at + 0x14) as usize;
                        if v + 0x38 <= rec.len() {
                            put64(&mut rec, v + 0x28, alloc);
                            put64(&mut rec, v + 0x30, size);
                            by_dir.entry(le64(&rec, v) & REF_MASK).or_default().push((n, alloc, size));
                            changed = true;
                        }
                    }
                    at += len;
                }
                if changed {
                    self.put_record(r, &rec)?;
                }
            }
        }
        for (dir, files) in by_dir {
            let mut keys = self.index_keys(dir)?;
            for k in keys.iter_mut() {
                if let Some(&(_, alloc, size)) = files.iter().find(|f| f.0 == k.rf & REF_MASK) {
                    put64(&mut k.key, 0x28, alloc);
                    put64(&mut k.key, 0x30, size);
                }
            }
            self.set_index(dir, keys, false)?;
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // Folders

    /// All the names in folder `n`'s index, the volume's own and those for
    /// DOS too.
    fn index_keys(&mut self, n: u64) -> Result<Vec<Key>> {
        let rec = self.own_record(n)?;
        let list = attrs_of(&rec)?;
        let root = list
            .iter()
            .find(|a| a.ty == AT_INDEX_ROOT && a.name == I30)
            .and_then(|a| a.resident.clone())
            .ok_or(Error::NotDir)?;
        if root.len() < 0x20 {
            return Err(Error::Corrupt);
        }
        let mut out = Vec::new();
        let start = 0x10 + le32(&root, 0x10) as usize;
        let end = (0x10 + le32(&root, 0x14) as usize).min(root.len());
        raw_keys(&root, start, end, &mut out)?;
        let block = le32(&root, 8) as usize;
        let alloc = merge(list.iter().filter(|a| a.ty == AT_INDEX_ALLOC && a.name == I30))?;
        if alloc.size > 0 {
            if !(512..=65536).contains(&block) || !block.is_power_of_two() {
                return Err(Error::Corrupt);
            }
            let bitmap = match list.iter().find(|a| a.ty == AT_BITMAP && a.name == I30) {
                Some(a) => match &a.resident {
                    Some(v) => v.clone(),
                    None => {
                        let d = Data { runs: a.runs.clone(), size: a.size, init: a.init, ..Data::default() };
                        self.read_all_data(&d)?
                    }
                },
                None => return Err(Error::Corrupt),
            };
            let mut buf = vec![0u8; block];
            for b in 0..alloc.size / block as u64 {
                if !bit(&bitmap, b as usize) {
                    continue;
                }
                self.read_data(u64::MAX, &alloc, b * block as u64, &mut buf)?;
                fixup(&mut buf, b"INDX")?;
                let start = 0x18 + le32(&buf, 0x18) as usize;
                let end = (0x18 + le32(&buf, 0x1C) as usize).min(block);
                raw_keys(&buf, start, end, &mut out)?;
            }
        }
        Ok(out)
    }

    fn collate(&self, a: &[u8], b: &[u8]) -> Ordering {
        let name = |k: &[u8]| -> Vec<u16> {
            let n = k.get(0x40).copied().unwrap_or(0) as usize;
            k.get(0x42..0x42 + 2 * n).unwrap_or(&[]).chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
        };
        let (na, nb) = (name(a), name(b));
        let up = |u: &u16| self.upcase.get(*u as usize).copied().unwrap_or(*u);
        na.iter().map(up).cmp(nb.iter().map(up)).then(na.cmp(&nb))
    }

    /// Writes folder `dir`'s index anew with `keys`: in its record while
    /// they fit, else as a B-tree of index blocks under it.
    fn set_index(&mut self, dir: u64, mut keys: Vec<Key>, touched: bool) -> Result<()> {
        keys.sort_by(|a, b| self.collate(&a.key, &b.key));
        let now = self.now();
        let cs = self.geo.cluster;
        let rs = self.geo.record;
        let mut rec = self.own_record(dir)?;
        let (rat, rlen) = find_attr(&rec, AT_INDEX_ROOT, &I30).ok_or(Error::NotDir)?;
        let root = parse_attr(&rec[rat..rat + rlen])?.resident.ok_or(Error::Corrupt)?;
        if root.len() < 0x20 {
            return Err(Error::Corrupt);
        }
        let head = root[..0x10].to_vec();
        let block = le32(&root, 8) as usize;
        if !(512..=65536).contains(&block) || !block.is_power_of_two() {
            return Err(Error::Corrupt);
        }
        let alloc_at = find_attr(&rec, AT_INDEX_ALLOC, &I30);
        let bitmap_at = find_attr(&rec, AT_BITMAP, &I30);
        let others = le32(&rec, 0x18) as usize - rlen - alloc_at.map_or(0, |a| a.1) - bitmap_at.map_or(0, |a| a.1);
        let mut small = Vec::new();
        for k in &keys {
            small.extend_from_slice(&entry(k.rf, &k.key, None, false));
        }
        small.extend_from_slice(&entry(0, &[], None, true));
        let small_attr = resident(AT_INDEX_ROOT, &I30, &root_value(&head, &small, false), false);
        if others + small_attr.len() <= rs {
            // All in the record: no blocks.
            let mut a = small_attr;
            let old_runs = match alloc_at {
                Some((at, len)) => parse_attr(&rec[at..at + len])?.runs,
                None => Vec::new(),
            };
            for t in [AT_BITMAP, AT_INDEX_ALLOC] {
                if let Some((at, _)) = find_attr(&rec, t, &I30) {
                    remove_attr(&mut rec, at);
                }
            }
            let (rat, _) = find_attr(&rec, AT_INDEX_ROOT, &I30).ok_or(Error::Corrupt)?;
            replace_attr(&mut rec, rat, &mut a)?;
            if touched {
                touch(&mut rec, now);
            }
            self.put_record(dir, &rec)?;
            if !old_runs.is_empty() {
                self.free_clusters(&old_runs)?;
            }
            return Ok(());
        }
        // Blocks, level by level from the leaves up, until one holds the
        // top; the record keeps only a pointer to it.
        let first = align8(0x28 + 2 * (block / 512 + 1));
        let cap = block - first;
        let vcn_of = |i: usize| -> u64 {
            let bytes = (i * block) as u64;
            if block as u64 >= cs {
                bytes / cs
            } else {
                bytes / 512
            }
        };
        let mut blocks: Vec<(Vec<u8>, bool)> = Vec::new();
        let mut level = keys;
        let mut children: Vec<Option<u64>> = vec![None; level.len() + 1];
        let top = loop {
            let groups = pack(&level, &children, cap)?;
            let mut up = Vec::new();
            let mut up_children = Vec::new();
            for (gi, g) in groups.iter().enumerate() {
                let mut e = Vec::new();
                for i in g.clone() {
                    e.extend_from_slice(&entry(level[i].rf, &level[i].key, children[i], false));
                }
                e.extend_from_slice(&entry(0, &[], children[g.end], true));
                let vcn = vcn_of(blocks.len());
                blocks.push((e, children[0].is_some()));
                up_children.push(Some(vcn));
                if gi + 1 < groups.len() {
                    up.push(level[g.end].clone());
                }
            }
            if groups.len() == 1 {
                break up_children[0].unwrap();
            }
            level = up;
            children = up_children;
        };
        // Clusters for the blocks.
        let count = blocks.len();
        let (mut runs, old_size) = match alloc_at {
            Some((at, len)) => {
                let a = parse_attr(&rec[at..at + len])?;
                (a.runs, a.size)
            }
            None => (Vec::new(), 0),
        };
        let size = old_size.max((count * block) as u64);
        let clusters = size.div_ceil(cs);
        let have = runs.last().map_or(0, |r| r.vcn + r.len);
        if clusters > have {
            self.resize_runs(&mut runs, clusters)?;
        }
        let clusters = runs.last().map_or(0, |r| r.vcn + r.len);
        let d = Data { runs: runs.clone(), size, init: size, ..Data::default() };
        for (i, (e, children)) in blocks.iter().enumerate() {
            let mut b = indx(block, vcn_of(i), e, *children);
            protect(&mut b);
            self.write_data(&d, (i * block) as u64, &b)?;
        }
        // Which blocks are used.
        let total = (size / block as u64) as usize;
        let mut bm = vec![0u8; align8(total.div_ceil(8)).max(8)];
        for i in 0..count {
            bm[i / 8] |= 1 << (i % 8);
        }
        // The record: the root, then the blocks' attribute, then the
        // bitmap (in the record, or its clusters written first).
        let mut ra = resident(AT_INDEX_ROOT, &I30, &root_value(&head, &entry(0, &[], Some(top), true), true), false);
        let (rat, _) = find_attr(&rec, AT_INDEX_ROOT, &I30).ok_or(Error::Corrupt)?;
        replace_attr(&mut rec, rat, &mut ra)?;
        let mut aa = nonresident(AT_INDEX_ALLOC, &I30, &runs, clusters, cs, size, size);
        match find_attr(&rec, AT_INDEX_ALLOC, &I30) {
            Some((at, _)) => replace_attr(&mut rec, at, &mut aa)?,
            None => insert_attr(&mut rec, &mut aa)?,
        }
        let old_bm = match find_attr(&rec, AT_BITMAP, &I30) {
            Some((at, len)) => Some((at, parse_attr(&rec[at..at + len])?)),
            None => None,
        };
        match old_bm {
            Some((at, a)) if a.resident.is_none() => {
                let mut bruns = a.runs;
                let bcl = (bm.len() as u64).div_ceil(cs);
                self.resize_runs(&mut bruns, bcl)?;
                let bd = Data { runs: bruns.clone(), size: bm.len() as u64, init: bm.len() as u64, ..Data::default() };
                let mut padded = bm.clone();
                padded.resize((bcl * cs) as usize, 0);
                self.write_data(&bd, 0, &padded)?;
                let mut ba = nonresident(AT_BITMAP, &I30, &bruns, bcl, cs, bm.len() as u64, bm.len() as u64);
                replace_attr(&mut rec, at, &mut ba)?;
            }
            Some((at, _)) => {
                let mut ba = resident(AT_BITMAP, &I30, &bm, false);
                replace_attr(&mut rec, at, &mut ba)?;
            }
            None => {
                let mut ba = resident(AT_BITMAP, &I30, &bm, false);
                insert_attr(&mut rec, &mut ba)?;
            }
        }
        if touched {
            touch(&mut rec, now);
        }
        self.put_record(dir, &rec)
    }

    // ------------------------------------------------------------------
    // Names

    /// The file named `name` in folder `dir`, and its name as written.
    fn entry_in(&mut self, dir: u64, name: &str) -> Result<(u64, String)> {
        let list = self.list(dir)?;
        if let Some(e) = list.iter().find(|e| e.name == name) {
            return Ok((e.rec, e.name.clone()));
        }
        list.iter().find(|e| self.same(&e.name, name)).map(|e| (e.rec, e.name.clone())).ok_or(Error::NotFound)
    }

    fn forget(&mut self) {
        self.listings.clear();
        self.infos.clear();
        self.last = None;
        self.unit = None;
    }

    pub(crate) fn create_node(&mut self, dir: u64, name: &str, kind: Kind) -> Result<u64> {
        let name16 = check_name(name)?;
        let is_dir = match kind {
            Kind::File => false,
            Kind::Dir => true,
            _ => return Err(Error::InvalidName),
        };
        if !self.info(dir)?.dir {
            return Err(Error::NotDir);
        }
        match self.entry_in(dir, name) {
            Ok(_) => return Err(Error::Exists),
            Err(Error::NotFound) => {}
            Err(e) => return Err(e),
        }
        // A folder whose index is out of reach takes no names.
        let keys = self.index_keys(dir)?;
        self.begin()?;
        let now = self.now();
        let parent = self.ref_of(dir)?;
        let (n, seq) = self.new_record()?;
        let mut rec = blank_record(self.geo.record, n, seq);
        put16(&mut rec, 0x12, 1);
        put16(&mut rec, 0x16, if is_dir { 3 } else { 1 });
        let fa = if is_dir { FA_ARCHIVE | FA_DIR } else { FA_ARCHIVE };
        let ns = if dos_name(&name16) { NS_BOTH } else { NS_POSIX };
        let fnv = fn_value(parent, now, fa, &name16, ns);
        let mut attrs = vec![
            resident(AT_STANDARD, &[], &si_value(now), false),
            resident(AT_FILE_NAME, &[], &fnv, true),
            resident(AT_SECURITY, &[], &security(is_dir), false),
        ];
        if is_dir {
            // Index blocks as big as the parent's.
            let prec = self.record(dir)?;
            let (at, len) = find_attr(&prec, AT_INDEX_ROOT, &I30).ok_or(Error::Corrupt)?;
            let proot = parse_attr(&prec[at..at + len])?.resident.ok_or(Error::Corrupt)?;
            let mut head = vec![0u8; 0x10];
            put32(&mut head, 0, AT_FILE_NAME);
            put32(&mut head, 4, 1); // names collate as names
            head[8..0x0D].copy_from_slice(&proot[8..0x0D]);
            attrs.push(resident(AT_INDEX_ROOT, &I30, &root_value(&head, &entry(0, &[], None, true), false), false));
        } else {
            attrs.push(resident(AT_DATA, &[], &[], false));
        }
        for a in attrs.iter_mut() {
            insert_attr(&mut rec, a)?;
        }
        self.put_record(n, &rec)?;
        let mut keys = keys;
        keys.push(Key { rf: n | (seq as u64) << 48, key: fnv });
        if let Err(e) = self.set_index(dir, keys, true) {
            self.drop_record(n)?;
            self.forget();
            return Err(e);
        }
        self.forget();
        Ok(n)
    }

    /// Record `n` freed, with its clusters.
    fn drop_record(&mut self, n: u64) -> Result<()> {
        let mut rec = self.record(n)?;
        for a in attrs_of(&rec)? {
            if a.resident.is_none() {
                self.free_clusters(&a.runs)?;
            }
        }
        let f = le16(&rec, 0x16);
        put16(&mut rec, 0x16, f & !3);
        let seq = le16(&rec, 0x10).wrapping_add(1);
        put16(&mut rec, 0x10, if seq == 0 { 1 } else { seq });
        put16(&mut rec, 0x12, 0);
        self.put_record(n, &rec)?;
        self.set_mft_bit(n, false)?;
        if let Ok(rw) = self.rw() {
            rw.sizes.remove(&n);
        }
        Ok(())
    }

    /// All the $FILE_NAMEs of file `n`, in whichever record: the record,
    /// the offset there, the value.
    fn all_names(&mut self, n: u64) -> Result<Vec<(u64, usize, Vec<u8>)>> {
        let mut all = Vec::new();
        for r in self.records_of(n)? {
            let rec = self.record_of(n, r)?;
            let mut at = le16(&rec, 0x14) as usize;
            while at + 8 <= rec.len() && le32(&rec, at) != AT_END {
                let len = le32(&rec, at + 4) as usize;
                if len == 0 {
                    break;
                }
                if le32(&rec, at) == AT_FILE_NAME && rec[at + 8] == 0 {
                    let v = at + le16(&rec, at + 0x14) as usize;
                    let vl = le32(&rec, at + 0x10) as usize;
                    if let Some(val) = rec.get(v..v + vl) {
                        all.push((r, at, val.to_vec()));
                    }
                }
                at += len;
            }
        }
        Ok(all)
    }

    /// The names of `all` that `name` in `dir` stands for: that one, and
    /// the DOS name beside a Windows one.
    fn names_of(all: &[(u64, usize, Vec<u8>)], dir: u64, name: &str) -> Vec<(u64, usize, Vec<u8>)> {
        let in_dir = |v: &[u8]| v.len() >= 0x42 && le64(v, 0) & REF_MASK == dir;
        let name_of = |v: &[u8]| {
            let k = v[0x40] as usize;
            utf16(v.get(0x42..0x42 + 2 * k).unwrap_or(&[]))
        };
        let Some(main) = all.iter().find(|(_, _, v)| in_dir(v) && v[0x41] != NS_DOS && name_of(v) == name).cloned() else {
            return Vec::new();
        };
        let mut out = vec![main.clone()];
        if main.2[0x41] == NS_WIN32 {
            if let Some(dos) = all.iter().find(|(_, _, v)| in_dir(v) && v[0x41] == NS_DOS) {
                out.push(dos.clone());
            }
        }
        out
    }

    /// Takes the names `gone` out of the records of file `n` (in `recs`,
    /// read and not yet written), and out of its attribute list: those
    /// list entries it returns.
    fn take_names(recs: &mut BTreeMap<u64, Vec<u8>>, gone: &[(u64, usize, Vec<u8>)]) -> Vec<(u64, u16)> {
        let mut ids = Vec::new();
        let mut by_rec: Vec<(u64, usize)> = gone.iter().map(|g| (g.0, g.1)).collect();
        by_rec.sort_unstable_by(|a, b| b.1.cmp(&a.1));
        for (r, at) in by_rec {
            let rec = recs.get_mut(&r).unwrap();
            ids.push((r, le16(rec, at + 0x0E)));
            remove_attr(rec, at);
        }
        ids
    }

    /// Writes the records of file `n` in `recs`, its base record touched,
    /// and its list without the entries `ids` (records left empty are
    /// freed) and with `add`.
    fn put_records(&mut self, n: u64, mut recs: BTreeMap<u64, Vec<u8>>, ids: &[(u64, u16)], add: Option<ListEntry>) -> Result<()> {
        let list = self.attr_list(n)?;
        let now = self.now();
        if let Some(base) = recs.get_mut(&n) {
            touch(base, now);
        }
        let mut emptied = Vec::new();
        for (r, rec) in &recs {
            if *r != n && le32(rec, le16(rec, 0x14) as usize) == AT_END {
                emptied.push(*r);
            } else {
                self.put_record(*r, rec)?;
            }
        }
        if let Some(mut list) = list {
            list.retain(|e| !(e.ty == AT_FILE_NAME && ids.contains(&(e.rf & REF_MASK, e.id))));
            list.retain(|e| !emptied.contains(&(e.rf & REF_MASK)));
            if let Some(e) = add {
                let at = list.iter().position(|x| x.ty > e.ty).unwrap_or(list.len());
                list.insert(at, e);
            }
            self.put_list(n, &list)?;
        }
        for r in emptied {
            self.drop_record(r)?;
        }
        Ok(())
    }

    pub(crate) fn remove_node(&mut self, dir: u64, name: &str) -> Result<()> {
        let (n, real) = self.entry_in(dir, name)?;
        if n < FIRST_USER {
            return Err(Error::ReadOnly);
        }
        if self.info(n)?.dir && !self.list(n)?.is_empty() {
            return Err(Error::NotEmpty);
        }
        let all = self.all_names(n)?;
        let gone = Self::names_of(&all, dir, &real);
        if gone.is_empty() {
            return Err(Error::Corrupt);
        }
        let records = self.records_of(n)?;
        let mut keys = self.index_keys(dir)?;
        self.begin()?;
        keys.retain(|k| !(k.rf & REF_MASK == n && gone.iter().any(|(_, _, v)| v.get(0x40..) == k.key.get(0x40..))));
        // The name goes from the folder first: a crash then leaves a file
        // with no name, which chkdsk finds, not a name with no file.
        self.set_index(dir, keys, true)?;
        if all.len() == gone.len() {
            // The last name: the file goes, all its records.
            for &r in records.iter().rev() {
                self.drop_record(r)?;
            }
        } else {
            let mut recs = BTreeMap::new();
            recs.insert(n, self.base_record(n)?);
            for g in &gone {
                if !recs.contains_key(&g.0) {
                    let rec = self.record_of(n, g.0)?;
                    recs.insert(g.0, rec);
                }
            }
            let ids = Self::take_names(&mut recs, &gone);
            let base = recs.get_mut(&n).unwrap();
            let links = le16(base, 0x12).saturating_sub(gone.len() as u16).max(1);
            put16(base, 0x12, links);
            self.put_records(n, recs, &ids, None)?;
        }
        self.forget();
        Ok(())
    }

    pub(crate) fn rename_node(&mut self, dir: u64, name: &str, new_dir: u64, new_name: &str) -> Result<()> {
        let name16 = check_name(new_name)?;
        let (n, real) = self.entry_in(dir, name)?;
        if n < FIRST_USER {
            return Err(Error::ReadOnly);
        }
        if !self.info(new_dir)?.dir {
            return Err(Error::NotDir);
        }
        match self.entry_in(new_dir, new_name) {
            Ok((o, _)) if o != n => return Err(Error::Exists),
            Ok(_) | Err(Error::NotFound) => {}
            Err(e) => return Err(e),
        }
        if dir == new_dir && real == new_name {
            return Ok(());
        }
        // A folder cannot go inside itself.
        if self.info(n)?.dir {
            let mut up = new_dir;
            let mut steps = 0;
            while up != REC_ROOT {
                if up == n {
                    return Err(Error::InvalidName);
                }
                up = self.info(up)?.parent;
                steps += 1;
                if steps > 4096 {
                    return Err(Error::Loop);
                }
            }
        }
        let all = self.all_names(n)?;
        let gone = Self::names_of(&all, dir, &real);
        if gone.is_empty() {
            return Err(Error::Corrupt);
        }
        let listed = self.attr_list(n)?.is_some();
        let old_keys = self.index_keys(dir)?;
        let new_keys = if dir == new_dir { None } else { Some(self.index_keys(new_dir)?) };
        self.begin()?;
        let now = self.now();
        let parent = self.ref_of(new_dir)?;
        let template = &gone[0].2;
        let ns = if dos_name(&name16) { NS_BOTH } else { NS_POSIX };
        let mut fnv = fn_value(parent, now, le32(template, 0x38), &name16, ns);
        fnv[8..0x10].copy_from_slice(&template[8..0x10]); // created
        fnv[0x10..0x18].copy_from_slice(&template[0x10..0x18]); // changed
        fnv[0x28..0x38].copy_from_slice(&template[0x28..0x38]); // sizes
        let mut recs = BTreeMap::new();
        recs.insert(n, self.base_record(n)?);
        for g in &gone {
            if !recs.contains_key(&g.0) {
                let rec = self.record_of(n, g.0)?;
                recs.insert(g.0, rec);
            }
        }
        let ids = Self::take_names(&mut recs, &gone);
        // The new name in the file's own record, or where the old one was.
        let mut a = resident(AT_FILE_NAME, &[], &fnv, true);
        let mut order: Vec<u64> = vec![n];
        order.extend(gone.iter().map(|g| g.0).filter(|&r| r != n));
        let mut put_in = None;
        for r in order {
            if !listed && r != n {
                break;
            }
            if insert_attr(recs.get_mut(&r).unwrap(), &mut a).is_ok() {
                put_in = Some(r);
                break;
            }
        }
        let Some(put_in) = put_in else { return Err(Error::TooFragmented) };
        let base = recs.get_mut(&n).unwrap();
        let links = le16(base, 0x12).saturating_sub(gone.len() as u16) + 1;
        put16(base, 0x12, links);
        let add = if listed {
            let rf = put_in | (le16(&recs[&put_in], 0x10) as u64) << 48;
            Some(ListEntry { ty: AT_FILE_NAME, name: Vec::new(), vcn: 0, rf, id: le16(&a, 0x0E) })
        } else {
            None
        };
        self.put_records(n, recs, &ids, add)?;
        let rf = self.ref_of(n)?;
        let mut old_keys = old_keys;
        old_keys.retain(|k| !(k.rf & REF_MASK == n && gone.iter().any(|(_, _, v)| v.get(0x40..) == k.key.get(0x40..))));
        let key = Key { rf, key: fnv };
        match new_keys {
            None => {
                old_keys.push(key);
                self.set_index(dir, old_keys, true)?;
            }
            Some(mut nk) => {
                // The new name first: a crash leaves two names, not none.
                nk.push(key);
                self.set_index(new_dir, nk, true)?;
                self.set_index(dir, old_keys, true)?;
            }
        }
        if let Ok(rw) = self.rw() {
            rw.sizes.insert(n);
        }
        self.forget();
        Ok(())
    }
}

// ----------------------------------------------------------------------------
// Building records

/// One entry of an attribute list: which record holds (a piece of) an
/// attribute.
#[derive(Clone, Debug)]
struct ListEntry {
    ty: u32,
    name: Vec<u16>,
    vcn: u64,
    /// The record's reference (number and sequence).
    rf: u64,
    id: u16,
}

fn align8(n: usize) -> usize {
    (n + 7) & !7
}

fn put16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn put64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

/// The update sequence: the last two bytes of each 512-byte stride kept
/// aside and replaced by a number that a torn write would leave unequal.
fn protect(b: &mut [u8]) {
    let at = le16(b, 4) as usize;
    let count = le16(b, 6) as usize;
    let mut usn = le16(b, at).wrapping_add(1);
    if usn == 0 || usn == 0xFFFF {
        usn = 1;
    }
    put16(b, at, usn);
    for i in 1..count {
        let end = i * 512 - 2;
        b[at + 2 * i] = b[end];
        b[at + 2 * i + 1] = b[end + 1];
        put16(b, end, usn);
    }
}

/// A record not in use, with no attributes.
fn blank_record(size: usize, n: u64, seq: u16) -> Vec<u8> {
    let mut r = vec![0u8; size];
    r[..4].copy_from_slice(b"FILE");
    let count = size / 512 + 1;
    put16(&mut r, 4, 0x30);
    put16(&mut r, 6, count as u16);
    put16(&mut r, 0x10, seq);
    let first = align8(0x30 + 2 * count);
    put16(&mut r, 0x14, first as u16);
    put32(&mut r, 0x18, (first + 8) as u32);
    put32(&mut r, 0x1C, size as u32);
    put32(&mut r, 0x2C, n as u32);
    put32(&mut r, first, AT_END);
    r
}

/// The offset and length of attribute `ty` named `name` in a record.
fn find_attr(rec: &[u8], ty: u32, name: &[u16]) -> Option<(usize, usize)> {
    let mut at = le16(rec, 0x14) as usize;
    let used = (le32(rec, 0x18) as usize).min(rec.len());
    while at + 8 <= used {
        let t = le32(rec, at);
        if t == AT_END {
            return None;
        }
        let len = le32(rec, at + 4) as usize;
        if len < 0x18 || at + len > used {
            return None;
        }
        if t == ty && attr_name(&rec[at..at + len]) == name {
            return Some((at, len));
        }
        at += len;
    }
    None
}

fn attr_name(a: &[u8]) -> Vec<u16> {
    let n = a[9] as usize;
    let at = le16(a, 0x0A) as usize;
    a.get(at..at + 2 * n).unwrap_or(&[]).chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
}

fn remove_attr(rec: &mut [u8], at: usize) {
    let len = le32(rec, at + 4) as usize;
    let used = le32(rec, 0x18) as usize;
    rec.copy_within(at + len..used, at);
    rec[used - len..used].fill(0);
    put32(rec, 0x18, (used - len) as u32);
}

/// Puts attribute `a` in its place among the others (by type, then
/// name), numbering it.
fn insert_attr(rec: &mut [u8], a: &mut [u8]) -> Result<()> {
    let used = le32(rec, 0x18) as usize;
    if used + a.len() > rec.len() {
        return Err(Error::NoSpace);
    }
    let ty = le32(a, 0);
    let name = attr_name(a);
    let mut at = le16(rec, 0x14) as usize;
    while at + 8 <= used {
        let t = le32(rec, at);
        if t == AT_END || t > ty || (t == ty && attr_name(&rec[at..]) > name) {
            break;
        }
        let len = le32(rec, at + 4) as usize;
        if len == 0 {
            return Err(Error::Corrupt);
        }
        at += len;
    }
    let inst = le16(rec, 0x28);
    put16(a, 0x0E, inst);
    put16(rec, 0x28, inst.wrapping_add(1));
    rec.copy_within(at..used, at + a.len());
    rec[at..at + a.len()].copy_from_slice(a);
    put32(rec, 0x18, (used + a.len()) as u32);
    Ok(())
}

/// Puts `a` in the place of the attribute at `at`, keeping its number.
fn replace_attr(rec: &mut [u8], at: usize, a: &mut [u8]) -> Result<()> {
    let old = le32(rec, at + 4) as usize;
    let used = le32(rec, 0x18) as usize;
    if used > rec.len() || at.checked_add(old).is_none_or(|e| e > used) {
        return Err(Error::Corrupt);
    }
    let new_used = used - old + a.len();
    if new_used > rec.len() {
        return Err(Error::NoSpace);
    }
    put16(a, 0x0E, le16(rec, at + 0x0E));
    rec.copy_within(at + old..used, at + a.len());
    rec[at..at + a.len()].copy_from_slice(a);
    if new_used < used {
        rec[new_used..used].fill(0);
    }
    put32(rec, 0x18, new_used as u32);
    Ok(())
}

fn resident(ty: u32, name: &[u16], value: &[u8], indexed: bool) -> Vec<u8> {
    let vat = align8(0x18 + 2 * name.len());
    let len = align8(vat + value.len());
    let mut a = vec![0u8; len];
    put32(&mut a, 0, ty);
    put32(&mut a, 4, len as u32);
    a[9] = name.len() as u8;
    put16(&mut a, 0x0A, 0x18);
    for (i, u) in name.iter().enumerate() {
        put16(&mut a, 0x18 + 2 * i, *u);
    }
    put32(&mut a, 0x10, value.len() as u32);
    put16(&mut a, 0x14, vat as u16);
    a[0x16] = indexed as u8;
    a[vat..vat + value.len()].copy_from_slice(value);
    a
}

fn nonresident(ty: u32, name: &[u16], runs: &[Run], clusters: u64, cs: u64, size: u64, init: u64) -> Vec<u8> {
    nonresident_with(ty, name, runs, clusters, cs, size, init, 0, 0)
}

/// A non-resident attribute with `flags` (compressed, sparse): those carry
/// the clusters really stored at 0x40, and `cu` the compression unit
/// (as a power of two clusters).
#[allow(clippy::too_many_arguments)]
fn nonresident_with(ty: u32, name: &[u16], runs: &[Run], clusters: u64, cs: u64, size: u64, init: u64, flags: u16, cu: u16) -> Vec<u8> {
    let packed = flags & (FL_COMPRESSED | FL_SPARSE) != 0;
    let head = if packed { 0x48 } else { 0x40 };
    let mp_at = align8(head + 2 * name.len());
    let mp = encode_runs(runs);
    let len = align8(mp_at + mp.len());
    let mut a = vec![0u8; len];
    put32(&mut a, 0, ty);
    put32(&mut a, 4, len as u32);
    a[8] = 1;
    a[9] = name.len() as u8;
    put16(&mut a, 0x0A, head as u16);
    put16(&mut a, 0x0C, flags);
    for (i, u) in name.iter().enumerate() {
        put16(&mut a, head + 2 * i, *u);
    }
    put64(&mut a, 0x10, 0);
    // The last cluster (none: -1).
    put64(&mut a, 0x18, clusters.wrapping_sub(1));
    put16(&mut a, 0x20, mp_at as u16);
    put16(&mut a, 0x22, cu);
    put64(&mut a, 0x28, clusters * cs);
    put64(&mut a, 0x30, size);
    put64(&mut a, 0x38, init.min(size));
    if packed {
        let stored: u64 = runs.iter().filter(|r| r.lcn.is_some()).map(|r| r.len).sum();
        put64(&mut a, 0x40, stored * cs);
    }
    a[mp_at..mp_at + mp.len()].copy_from_slice(&mp);
    a
}

/// Puts clusters `vcn..vcn + len` of `runs` at `lcn` (none: a hole),
/// whatever they were; pieces that follow on are joined.
fn splice(runs: &mut Vec<Run>, vcn: u64, len: u64, lcn: Option<u64>) {
    let end = vcn + len;
    let mut out: Vec<Run> = Vec::with_capacity(runs.len() + 2);
    let mut placed = false;
    for r in runs.iter() {
        let (s, e) = (r.vcn, r.vcn + r.len);
        if e <= vcn || s >= end {
            if s >= end && !placed {
                out.push(Run { vcn, len, lcn });
                placed = true;
            }
            out.push(*r);
            continue;
        }
        if s < vcn {
            out.push(Run { vcn: s, len: vcn - s, lcn: r.lcn });
        }
        if !placed {
            out.push(Run { vcn, len, lcn });
            placed = true;
        }
        if e > end {
            out.push(Run { vcn: end, len: e - end, lcn: r.lcn.map(|l| l + (end - s)) });
        }
    }
    if !placed {
        out.push(Run { vcn, len, lcn });
    }
    runs.clear();
    for r in out {
        if r.len == 0 {
            continue;
        }
        if let Some(p) = runs.last_mut() {
            let joins = p.vcn + p.len == r.vcn
                && match (p.lcn, r.lcn) {
                    (None, None) => true,
                    (Some(a), Some(b)) => a + p.len == b,
                    _ => false,
                };
            if joins {
                p.len += r.len;
                continue;
            }
        }
        runs.push(r);
    }
}

/// One compression unit packed with LZNT1, chunk by chunk of 4096 bytes
/// (a chunk that does not shrink is kept as it is).
fn lznt1_pack(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len() / 2);
    for chunk in src.chunks(4096) {
        let packed = pack_chunk(chunk);
        match packed {
            Some(p) => {
                put_le16(&mut out, 0xB000 | (p.len() - 1) as u16);
                out.extend_from_slice(&p);
            }
            None => {
                put_le16(&mut out, 0x3000 | (chunk.len() - 1) as u16);
                out.extend_from_slice(chunk);
            }
        }
    }
    out
}

fn put_le16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}

/// A chunk compressed, if that makes it shorter.
fn pack_chunk(c: &[u8]) -> Option<Vec<u8>> {
    const HASH: usize = 1 << 12;
    const DEPTH: usize = 32;
    let n = c.len();
    let mut head = vec![usize::MAX; HASH];
    let mut prev = vec![usize::MAX; n];
    let hash = |i: usize| ((c[i] as usize) << 8 ^ (c[i + 1] as usize) << 4 ^ c[i + 2] as usize) & (HASH - 1);
    let mut out = Vec::with_capacity(n);
    let mut i = 0;
    let insert = |i: usize, head: &mut Vec<usize>, prev: &mut Vec<usize>| {
        if i + 3 <= n {
            let h = hash(i);
            prev[i] = head[h];
            head[h] = i;
        }
    };
    while i < n {
        let tags_at = out.len();
        out.push(0u8);
        for bit in 0..8 {
            if i >= n {
                break;
            }
            // Bits for the distance grow with the position.
            let mut lg = 0;
            let mut p = i.max(1) - 1;
            while p >= 0x10 {
                p >>= 1;
                lg += 1;
            }
            let max_len = (0x0FFF >> lg) + 3;
            let max_back = 1usize << (4 + lg);
            let (mut best, mut best_at) = (0, 0);
            if i > 0 && i + 3 <= n {
                let mut cand = head[hash(i)];
                let mut depth = 0;
                while cand != usize::MAX && depth < DEPTH && i - cand <= max_back {
                    let mut l = 0;
                    let lim = max_len.min(n - i);
                    while l < lim && c[cand + l] == c[i + l] {
                        l += 1;
                    }
                    if l > best {
                        best = l;
                        best_at = cand;
                        if l == lim {
                            break;
                        }
                    }
                    cand = prev[cand];
                    depth += 1;
                }
            }
            if best >= 3 {
                let t = ((i - best_at - 1) << (12 - lg)) | (best - 3);
                out.extend_from_slice(&(t as u16).to_le_bytes());
                out[tags_at] |= 1 << bit;
                for k in i..i + best {
                    insert(k, &mut head, &mut prev);
                }
                i += best;
            } else {
                out.push(c[i]);
                insert(i, &mut head, &mut prev);
                i += 1;
            }
            if out.len() >= n {
                return None;
            }
        }
    }
    Some(out)
}

/// Clusters `runs` reach to.
fn span(runs: &[Run]) -> u64 {
    runs.last().map_or(0, |r| r.vcn + r.len)
}

/// The stored pieces of `runs` within clusters `vcn..vcn + len`.
fn stored_in(runs: &[Run], vcn: u64, len: u64) -> Vec<Run> {
    let end = vcn + len;
    runs.iter()
        .filter(|r| r.lcn.is_some() && r.vcn < end && r.vcn + r.len > vcn)
        .map(|r| {
            let s = r.vcn.max(vcn);
            let e = (r.vcn + r.len).min(end);
            Run { vcn: s, len: e - s, lcn: r.lcn.map(|l| l + (s - r.vcn)) }
        })
        .collect()
}

/// `runs` ending at cluster `clusters` (what was past it is dropped, not
/// freed).
fn cut_runs(runs: &mut Vec<Run>, clusters: u64) {
    while let Some(r) = runs.last_mut() {
        if r.vcn >= clusters {
            runs.pop();
            continue;
        }
        if r.vcn + r.len > clusters {
            r.len = clusters - r.vcn;
        }
        break;
    }
}

fn encode_runs(runs: &[Run]) -> Vec<u8> {
    fn bytes(v: i64) -> usize {
        for n in 1..8 {
            let s = 64 - 8 * n as u32;
            if (v << s) >> s == v {
                return n;
            }
        }
        8
    }
    let mut out = Vec::new();
    let mut prev = 0i64;
    for r in runs {
        let lb = bytes(r.len as i64);
        match r.lcn {
            Some(l) => {
                let d = l as i64 - prev;
                let ob = bytes(d);
                out.push((ob << 4 | lb) as u8);
                out.extend_from_slice(&r.len.to_le_bytes()[..lb]);
                out.extend_from_slice(&d.to_le_bytes()[..ob]);
                prev = l as i64;
            }
            None => {
                out.push(lb as u8);
                out.extend_from_slice(&r.len.to_le_bytes()[..lb]);
            }
        }
    }
    out.push(0);
    out
}

fn push_run(runs: &mut Vec<Run>, vcn: u64, lcn: u64, len: u64) {
    if let Some(r) = runs.last_mut() {
        if r.vcn + r.len == vcn && r.lcn.is_some_and(|l| l + r.len == lcn) {
            r.len += len;
            return;
        }
    }
    runs.push(Run { vcn, len, lcn: Some(lcn) });
}

/// The times of a $STANDARD_INFORMATION (the short kind ntfs-3g writes,
/// its security in a $SECURITY_DESCRIPTOR of its own).
fn si_value(now: u64) -> Vec<u8> {
    let mut v = vec![0u8; 0x30];
    for i in 0..4 {
        put64(&mut v, 8 * i, now);
    }
    put32(&mut v, 0x20, FA_ARCHIVE);
    v
}

/// The file changed now: its times, and the archive mark.
fn touch(rec: &mut [u8], now: u64) {
    if let Some((at, _)) = find_attr(rec, AT_STANDARD, &[]) {
        if rec[at + 8] == 0 && le32(rec, at + 0x10) >= 0x24 {
            let v = at + le16(rec, at + 0x14) as usize;
            put64(rec, v + 8, now);
            put64(rec, v + 0x10, now);
            put64(rec, v + 0x18, now);
            let fa = le32(rec, v + 0x20);
            put32(rec, v + 0x20, fa | FA_ARCHIVE);
        }
    }
}

fn fn_value(parent: u64, now: u64, attrs: u32, name: &[u16], ns: u8) -> Vec<u8> {
    let mut v = vec![0u8; 0x42 + 2 * name.len()];
    put64(&mut v, 0, parent);
    for i in 1..5 {
        put64(&mut v, 8 * i, now);
    }
    put32(&mut v, 0x38, attrs);
    v[0x40] = name.len() as u8;
    v[0x41] = ns;
    for (i, u) in name.iter().enumerate() {
        put16(&mut v, 0x42 + 2 * i, *u);
    }
    v
}

/// Everyone may do anything, as on a disk from Linux; owned by the
/// administrators. Folders hand it on to what they hold.
fn security(dir: bool) -> Vec<u8> {
    const ADMINS: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x20, 2, 0, 0];
    const EVERYONE: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
    let mut v = vec![0u8; 80];
    v[0] = 1;
    put16(&mut v, 2, 0x8004); // self-relative, with a DACL
    put32(&mut v, 4, 48); // owner
    put32(&mut v, 8, 64); // group
    put32(&mut v, 0x10, 20); // DACL
    // The DACL: one entry.
    v[20] = 2;
    put16(&mut v, 22, 28);
    put16(&mut v, 24, 1);
    v[28] = 0; // allow
    v[29] = if dir { 3 } else { 0 }; // inherited by files and folders
    put16(&mut v, 30, 20);
    put32(&mut v, 32, 0x1F_01FF);
    v[36..48].copy_from_slice(&EVERYONE);
    v[48..64].copy_from_slice(&ADMINS);
    v[64..80].copy_from_slice(&ADMINS);
    v
}

fn root_value(head: &[u8], entries: &[u8], large: bool) -> Vec<u8> {
    let mut v = head[..0x10].to_vec();
    v.resize(0x20, 0);
    put32(&mut v, 0x10, 0x10);
    put32(&mut v, 0x14, (0x10 + entries.len()) as u32);
    put32(&mut v, 0x18, (0x10 + entries.len()) as u32);
    v[0x1C] = large as u8;
    v.extend_from_slice(entries);
    v
}

/// An index entry: a name (or the last entry, none), and the block of
/// names before it.
fn entry(rf: u64, key: &[u8], child: Option<u64>, last: bool) -> Vec<u8> {
    let klen = if last { 0 } else { key.len() };
    let len = align8(0x10 + klen) + if child.is_some() { 8 } else { 0 };
    let mut e = vec![0u8; len];
    if !last {
        put64(&mut e, 0, rf);
    }
    put16(&mut e, 8, len as u16);
    put16(&mut e, 0x0A, klen as u16);
    put16(&mut e, 0x0C, (child.is_some() as u16) | if last { 2 } else { 0 });
    e[0x10..0x10 + klen].copy_from_slice(&key[..klen]);
    if let Some(c) = child {
        put64(&mut e, len - 8, c);
    }
    e
}

fn entry_len(k: &Key, child: bool) -> usize {
    align8(0x10 + k.key.len()) + if child { 8 } else { 0 }
}

/// Index nodes of one level: the keys each holds; the key after each but
/// the last goes up a level.
fn pack(keys: &[Key], children: &[Option<u64>], cap: usize) -> Result<Vec<core::ops::Range<usize>>> {
    let child = children[0].is_some();
    let end = 0x10 + if child { 8 } else { 0 };
    let n = keys.len();
    let mut out = Vec::new();
    let mut a = 0;
    loop {
        let mut used = end;
        let mut b = a;
        while b < n && used + entry_len(&keys[b], child) <= cap {
            used += entry_len(&keys[b], child);
            b += 1;
        }
        if b == n {
            out.push(a..n);
            break;
        }
        if b == a {
            return Err(Error::Corrupt);
        }
        // Keys after the one that goes up, so no node is left empty.
        if b + 1 == n && b - a >= 2 {
            b -= 1;
        }
        out.push(a..b);
        a = b + 1;
        if a == n {
            out.push(n..n);
            break;
        }
    }
    Ok(out)
}

fn indx(block: usize, vcn: u64, entries: &[u8], children: bool) -> Vec<u8> {
    let mut b = vec![0u8; block];
    b[..4].copy_from_slice(b"INDX");
    let count = block / 512 + 1;
    put16(&mut b, 4, 0x28);
    put16(&mut b, 6, count as u16);
    put64(&mut b, 0x10, vcn);
    let first = align8(0x28 + 2 * count);
    put32(&mut b, 0x18, (first - 0x18) as u32);
    put32(&mut b, 0x1C, (first + entries.len() - 0x18) as u32);
    put32(&mut b, 0x20, (block - 0x18) as u32);
    b[0x24] = children as u8;
    b[first..first + entries.len()].copy_from_slice(entries);
    b
}

/// The entries of an index node, as they are.
fn raw_keys(b: &[u8], start: usize, end: usize, out: &mut Vec<Key>) -> Result<()> {
    let mut at = start;
    while at + 0x10 <= end {
        let len = le16(b, at + 8) as usize;
        let key = le16(b, at + 0x0A) as usize;
        if le16(b, at + 0x0C) & 2 != 0 {
            break;
        }
        if len < 0x10 || at + len > end || 0x10 + key > len || key < 0x42 {
            return Err(Error::Corrupt);
        }
        out.push(Key { rf: le64(b, at), key: b[at + 0x10..at + 0x10 + key].to_vec() });
        at += len;
    }
    Ok(())
}

fn check_name(name: &str) -> Result<Vec<u16>> {
    if name.is_empty() || name == "." || name == ".." {
        return Err(Error::InvalidName);
    }
    if name.chars().any(|c| (c as u32) < 0x20 || "\\/:*?\"<>|".contains(c)) || name.ends_with(['.', ' ']) {
        return Err(Error::InvalidName);
    }
    let v: Vec<u16> = name.encode_utf16().collect();
    if v.len() > 255 {
        return Err(Error::NameTooLong);
    }
    Ok(v)
}

/// Whether a name is a DOS name as it is (8.3, capitals): then one name
/// serves both.
fn dos_name(v: &[u16]) -> bool {
    let ok = |u: u16| {
        let c = u as u8;
        u < 0x80 && (c.is_ascii_uppercase() || c.is_ascii_digit() || b"!#$%&'()-@^_`{}~".contains(&c))
    };
    let dot = v.iter().position(|&u| u == b'.' as u16);
    let (base, ext) = match dot {
        Some(i) => (&v[..i], &v[i + 1..]),
        None => (v, &[][..]),
    };
    (1..=8).contains(&base.len()) && ext.len() <= 3 && (dot.is_none() || !ext.is_empty()) && base.iter().chain(ext).all(|&u| ok(u))
}
