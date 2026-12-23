//! NTFS, the file system of Windows disks: the MFT and its records (with
//! their update sequences, attribute lists in other records), data in
//! runs, sparse files, files compressed by Windows (LZNT1), folders as
//! B-trees of names ($I30), the volume's upcase table for names compared
//! as Windows does, its label and free space.
//!
//! [`NtfsFs::mount`] only reads. [`NtfsFs::mount_rw`] also writes (see
//! `write.rs`), but only a volume Windows closed properly: one left in
//! hibernation ("fast startup") or with work in its journal ($LogFile)
//! would be damaged, so it stays read only and says why.

#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
mod write;

use justfs::{read_bytes, BlockDevice, Clock, DirEntry, Error, Extent, FileSystem, Kind, Node, NodeId, Result, DIRECT_EXTENTS, ROOT};

/// Whether the first sector is an NTFS boot sector.
pub fn probe(sector0: &[u8]) -> bool {
    sector0.len() >= 512 && &sector0[3..11] == b"NTFS    " && Geo::parse(sector0).is_ok()
}

// Records the volume keeps for itself.
const REC_MFT: u64 = 0;
const REC_VOLUME: u64 = 3;
const REC_ROOT: u64 = 5;
const REC_BITMAP: u64 = 6;
const REC_UPCASE: u64 = 10;
/// Records below this are the volume's own ($MFT, $LogFile, ...).
const FIRST_USER: u64 = 16;

// Attribute types.
const AT_STANDARD: u32 = 0x10;
const AT_LIST: u32 = 0x20;
const AT_FILE_NAME: u32 = 0x30;
const AT_VOLUME_NAME: u32 = 0x60;
const AT_DATA: u32 = 0x80;
const AT_INDEX_ROOT: u32 = 0x90;
const AT_INDEX_ALLOC: u32 = 0xA0;
const AT_BITMAP: u32 = 0xB0;
const AT_END: u32 = 0xFFFF_FFFF;

// File attributes (in $STANDARD_INFORMATION and $FILE_NAME).
const FA_READONLY: u32 = 0x01;
const FA_HIDDEN: u32 = 0x02;
const FA_SYSTEM: u32 = 0x04;
const FA_DIR: u32 = 0x1000_0000;

const NS_DOS: u8 = 2;
const REF_MASK: u64 = 0xFFFF_FFFF_FFFF;

/// What the boot sector says.
#[derive(Clone, Debug)]
struct Geo {
    cluster: u64,
    clusters: u64,
    record: usize,
    mft: u64,
}

impl Geo {
    fn parse(b: &[u8]) -> Result<Geo> {
        if b.len() < 512 || b[510] != 0x55 || b[511] != 0xAA {
            return Err(Error::Corrupt);
        }
        let sector = le16(b, 0x0B) as u64;
        if !(256..=4096).contains(&sector) || !sector.is_power_of_two() {
            return Err(Error::Corrupt);
        }
        let spc = b[0x0D];
        let cluster = if spc <= 0x80 { spc as u64 * sector } else { 1u64 << (256 - spc as u32).min(31) };
        if cluster == 0 || !cluster.is_power_of_two() || cluster > 2 << 20 {
            return Err(Error::Corrupt);
        }
        let size = |v: u8| -> Option<u64> {
            let v = v as i8;
            if v > 0 {
                Some(v as u64 * cluster)
            } else if (-31..0).contains(&v) {
                Some(1u64 << -v)
            } else {
                None
            }
        };
        let record = size(b[0x40]).ok_or(Error::Corrupt)?;
        if !(256..=65536).contains(&record) || !record.is_power_of_two() {
            return Err(Error::Corrupt);
        }
        let clusters = le64(b, 0x28).saturating_mul(sector) / cluster;
        let mft = le64(b, 0x30);
        if mft >= clusters {
            return Err(Error::Corrupt);
        }
        Ok(Geo { cluster, clusters, record: record as usize, mft: mft * cluster })
    }
}

/// A piece of an attribute's data: `len` clusters from virtual cluster
/// `vcn`, at logical cluster `lcn`, or none (sparse).
#[derive(Clone, Copy, Debug)]
struct Run {
    vcn: u64,
    len: u64,
    lcn: Option<u64>,
}

/// An attribute's data.
#[derive(Clone, Debug, Default)]
struct Data {
    resident: Option<Vec<u8>>,
    runs: Vec<Run>,
    size: u64,
    /// Bytes past this read as zeros.
    init: u64,
    /// Clusters in a compression unit, or 0 when not compressed.
    unit: u64,
    encrypted: bool,
}

/// One attribute as found in a record.
struct Attr {
    ty: u32,
    name: Vec<u16>,
    resident: Option<Vec<u8>>,
    start_vcn: u64,
    runs: Vec<Run>,
    size: u64,
    init: u64,
    unit: u64,
    flags: u16,
}

/// What justOS keeps of a file.
#[derive(Clone, Debug)]
struct Info {
    parent: u64,
    dir: bool,
    size: u64,
    attrs: u32,
    created: u64,
    modified: u64,
}

/// A name in a folder.
#[derive(Clone, Debug)]
struct Entry {
    name: String,
    rec: u64,
    dir: bool,
}

pub struct NtfsFs<D> {
    dev: D,
    geo: Geo,
    label: String,
    free: u64,
    mft: Data,
    upcase: Vec<u16>,
    /// The last folders listed, the latest last.
    listings: Vec<(u64, Vec<Entry>)>,
    infos: alloc::collections::BTreeMap<u64, Info>,
    /// The data of the file read last.
    last: Option<(u64, Data)>,
    /// The compression unit decompressed last: file, unit, bytes.
    unit: Option<(u64, u64, Vec<u8>)>,
    /// What writing needs, when the volume is written.
    rw: Option<write::Rw>,
    /// Why a volume mounted to be written is only read.
    why: Option<&'static str>,
}

const LISTINGS: usize = 4;
const INFOS: usize = 4096;

fn id_of(rec: u64) -> NodeId {
    match rec {
        REC_ROOT => ROOT,
        REC_MFT => REC_ROOT as NodeId + 1,
        r => (r + 1) as NodeId,
    }
}

fn rec_of(id: NodeId) -> u64 {
    match id {
        ROOT => REC_ROOT,
        6 => REC_MFT,
        i => i as u64 - 1,
    }
}

impl<D: BlockDevice> NtfsFs<D> {
    pub fn mount(mut dev: D) -> Result<NtfsFs<D>> {
        let mut boot = [0u8; 512];
        read_bytes(&mut dev, 0, &mut boot)?;
        if &boot[3..11] != b"NTFS    " {
            return Err(Error::Corrupt);
        }
        let geo = Geo::parse(&boot)?;
        let mut fs = NtfsFs {
            dev,
            geo,
            label: String::new(),
            free: 0,
            mft: Data::default(),
            upcase: Vec::new(),
            listings: Vec::new(),
            infos: alloc::collections::BTreeMap::new(),
            last: None,
            unit: None,
            rw: None,
            why: None,
        };
        // The MFT's own record, where the boot sector says, tells where
        // the rest of the MFT is. Its first piece is enough to reach any
        // record that holds more of its runs.
        let mut rec = vec![0u8; fs.geo.record];
        read_bytes(&mut fs.dev, fs.geo.mft, &mut rec)?;
        fixup(&mut rec, b"FILE")?;
        let first = attrs_of(&rec)?;
        fs.mft = merge(first.iter().filter(|a| a.ty == AT_DATA && a.name.is_empty()))?;
        if first.iter().any(|a| a.ty == AT_LIST) {
            let all = fs.attrs(REC_MFT)?;
            fs.mft = merge(all.iter().filter(|a| a.ty == AT_DATA && a.name.is_empty()))?;
        }
        if fs.mft.runs.is_empty() {
            return Err(Error::Corrupt);
        }
        // Names compare through the volume's upcase table.
        let up = fs.data(REC_UPCASE, AT_DATA, &[])?;
        let raw = fs.read_all_data(&up)?;
        fs.upcase = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        // The label.
        if let Ok(list) = fs.attrs(REC_VOLUME) {
            if let Some(v) = list.iter().find(|a| a.ty == AT_VOLUME_NAME) {
                fs.label = utf16(v.resident.as_deref().unwrap_or(&[]));
            }
        }
        // Free space from the cluster bitmap.
        let bitmap = fs.data(REC_BITMAP, AT_DATA, &[])?;
        let mut used = 0u64;
        let mut piece = vec![0u8; 64 * 1024];
        let bytes = fs.geo.clusters.div_ceil(8);
        let mut at = 0;
        while at < bytes {
            let n = (bytes - at).min(piece.len() as u64) as usize;
            fs.read_data(u64::MAX, &bitmap, at, &mut piece[..n])?;
            let mut count = piece[..n].iter().map(|b| b.count_ones() as u64).sum::<u64>();
            if at + n as u64 == bytes && fs.geo.clusters % 8 != 0 {
                // Bits past the last cluster do not count.
                let extra = piece[n - 1] >> (fs.geo.clusters % 8);
                count -= extra.count_ones() as u64;
            }
            used += count;
            at += n as u64;
        }
        fs.free = fs.geo.clusters.saturating_sub(used);
        // The root must be a folder.
        if !fs.info(REC_ROOT)?.dir {
            return Err(Error::Corrupt);
        }
        Ok(fs)
    }

    /// Mounts the volume to be written too, if it can be safely (see
    /// [`NtfsFs::read_only_reason`] when not).
    pub fn mount_rw(dev: D, clock: &'static dyn Clock) -> Result<NtfsFs<D>> {
        let mut fs = Self::mount(dev)?;
        match fs.can_write(clock) {
            Ok(rw) => fs.rw = Some(rw),
            Err(why) => fs.why = Some(why),
        }
        Ok(fs)
    }

    /// Why a volume mounted with [`NtfsFs::mount_rw`] is only read.
    pub fn read_only_reason(&self) -> Option<&'static str> {
        self.why
    }

    pub fn device(&self) -> &D {
        &self.dev
    }

    /// Record `n` of the MFT, its update sequence applied.
    fn record(&mut self, n: u64) -> Result<Vec<u8>> {
        let mut rec = vec![0u8; self.geo.record];
        let mft = core::mem::take(&mut self.mft);
        let r = self.read_data(u64::MAX, &mft, n * self.geo.record as u64, &mut rec);
        self.mft = mft;
        r?;
        fixup(&mut rec, b"FILE")?;
        if le16(&rec, 0x16) & 1 == 0 {
            return Err(Error::NotFound); // not in use
        }
        Ok(rec)
    }

    /// The attributes of a file, also those in other records that its
    /// attribute list names.
    fn attrs(&mut self, n: u64) -> Result<Vec<Attr>> {
        let rec = self.record(n)?;
        if le64(&rec, 0x20) & REF_MASK != 0 {
            return Err(Error::NotFound); // a record extending another
        }
        let mut list = attrs_of(&rec)?;
        let Some(i) = list.iter().position(|a| a.ty == AT_LIST) else { return Ok(list) };
        let la = list.remove(i);
        let raw = match la.resident {
            Some(v) => v,
            None => {
                let d = Data { runs: la.runs, size: la.size, init: la.init, ..Data::default() };
                self.read_all_data(&d)?
            }
        };
        let mut others: Vec<u64> = Vec::new();
        let mut at = 0;
        while at + 0x1A <= raw.len() {
            let len = le16(&raw, at + 4) as usize;
            if len < 0x1A {
                break;
            }
            let r = le64(&raw, at + 0x10) & REF_MASK;
            if r != n && !others.contains(&r) {
                others.push(r);
            }
            at += len;
        }
        for r in others {
            let rec = self.record(r)?;
            list.extend(attrs_of(&rec)?.into_iter().filter(|a| a.ty != AT_LIST));
        }
        Ok(list)
    }

    /// The data of attribute `ty` named `name` of file `n`.
    fn data(&mut self, n: u64, ty: u32, name: &[u16]) -> Result<Data> {
        let list = self.attrs(n)?;
        let d = merge(list.iter().filter(|a| a.ty == ty && a.name == name))?;
        if d.resident.is_none() && d.runs.is_empty() && d.size > 0 {
            return Err(Error::NotFound);
        }
        Ok(d)
    }

    fn read_all_data(&mut self, d: &Data) -> Result<Vec<u8>> {
        if d.size > 256 << 20 {
            return Err(Error::Io);
        }
        let mut out = vec![0u8; d.size as usize];
        let n = self.read_data(u64::MAX, d, 0, &mut out)?;
        out.truncate(n);
        Ok(out)
    }

    /// Reads data from `off`; `file` names it for the cache of
    /// decompressed units (`u64::MAX`: none).
    fn read_data(&mut self, file: u64, d: &Data, off: u64, buf: &mut [u8]) -> Result<usize> {
        if d.encrypted {
            return Err(Error::Io);
        }
        if off >= d.size {
            return Ok(0);
        }
        let n = ((d.size - off).min(buf.len() as u64)) as usize;
        let buf = &mut buf[..n];
        if let Some(v) = &d.resident {
            let from = (off as usize).min(v.len());
            let k = (v.len() - from).min(n);
            buf[..k].copy_from_slice(&v[from..from + k]);
            buf[k..].fill(0);
            return Ok(n);
        }
        let cs = self.geo.cluster;
        if d.unit != 0 {
            return self.read_compressed(file, d, off, buf).map(|_| n);
        }
        let mut done = 0;
        while done < n {
            let at = off + done as u64;
            let vcn = at / cs;
            let within = at % cs;
            let run = find_run(&d.runs, vcn);
            // How far this run goes, in bytes from `at`.
            let (lcn, left) = match run {
                Some(r) => (r.lcn.map(|l| l + (vcn - r.vcn)), (r.vcn + r.len - vcn) * cs - within),
                None => (None, cs - within),
            };
            let k = (left.min((n - done) as u64)) as usize;
            let part = &mut buf[done..done + k];
            match lcn {
                Some(l) => {
                    if l + (within + k as u64).div_ceil(cs) > self.geo.clusters {
                        return Err(Error::Corrupt);
                    }
                    read_bytes(&mut self.dev, l * cs + within, part)?
                }
                None => part.fill(0),
            }
            done += k;
        }
        // Past the initialized size, zeros.
        if off + n as u64 > d.init {
            let from = d.init.saturating_sub(off) as usize;
            buf[from..].fill(0);
        }
        Ok(n)
    }

    fn read_compressed(&mut self, file: u64, d: &Data, off: u64, buf: &mut [u8]) -> Result<()> {
        let cs = self.geo.cluster;
        let unit_bytes = d.unit * cs;
        let mut done = 0;
        while done < buf.len() {
            let at = off + done as u64;
            let u = at / unit_bytes;
            let within = (at % unit_bytes) as usize;
            let k = (unit_bytes as usize - within).min(buf.len() - done);
            let cached = matches!(&self.unit, Some((f, cu, _)) if *f == file && *cu == u && file != u64::MAX);
            if !cached {
                let bytes = self.unit_bytes(d, u)?;
                self.unit = Some((file, u, bytes));
            }
            let (_, _, bytes) = self.unit.as_ref().unwrap();
            buf[done..done + k].copy_from_slice(&bytes[within..within + k]);
            done += k;
        }
        if off + buf.len() as u64 > d.init {
            let from = d.init.saturating_sub(off) as usize;
            buf[from..].fill(0);
        }
        Ok(())
    }

    /// Compression unit `u` of `d`, as the file reads.
    fn unit_bytes(&mut self, d: &Data, u: u64) -> Result<Vec<u8>> {
        let cs = self.geo.cluster;
        let first = u * d.unit;
        let mut lcns: Vec<Option<u64>> = Vec::with_capacity(d.unit as usize);
        for vcn in first..first + d.unit {
            lcns.push(find_run(&d.runs, vcn).and_then(|r| r.lcn.map(|l| l + (vcn - r.vcn))));
        }
        let stored = lcns.iter().take_while(|l| l.is_some()).count();
        let mut raw = vec![0u8; stored * cs as usize];
        for (i, l) in lcns[..stored].iter().enumerate() {
            let l = l.unwrap();
            if l >= self.geo.clusters {
                return Err(Error::Corrupt);
            }
            read_bytes(&mut self.dev, l * cs, &mut raw[i * cs as usize..(i + 1) * cs as usize])?;
        }
        let size = (d.unit * cs) as usize;
        if stored == d.unit as usize {
            return Ok(raw); // stored as is: compressing did not pay
        }
        if stored == 0 {
            return Ok(vec![0; size]); // all sparse
        }
        lznt1(&raw, size)
    }

    fn info(&mut self, n: u64) -> Result<Info> {
        if let Some(i) = self.infos.get(&n) {
            return Ok(i.clone());
        }
        let list = self.attrs(n)?;
        let mut info = Info { parent: REC_ROOT, dir: false, size: 0, attrs: 0, created: 0, modified: 0 };
        let mut named = false;
        for a in &list {
            let v = a.resident.as_deref().unwrap_or(&[]);
            match a.ty {
                AT_STANDARD if v.len() >= 0x24 => {
                    info.created = time(le64(v, 0));
                    info.modified = time(le64(v, 8));
                    info.attrs = le32(v, 0x20);
                }
                AT_FILE_NAME if v.len() >= 0x42 => {
                    // A name of the Windows kind before one only for DOS.
                    if !named || v[0x41] != NS_DOS {
                        info.parent = le64(v, 0) & REF_MASK;
                        named = v[0x41] != NS_DOS;
                    }
                }
                AT_INDEX_ROOT if a.name == I30 => info.dir = true,
                AT_DATA if a.name.is_empty() && a.start_vcn == 0 => info.size = a.size,
                _ => {}
            }
        }
        let rec = self.record(n)?;
        if le16(&rec, 0x16) & 2 != 0 {
            info.dir = true;
        }
        if info.dir {
            info.size = 0;
        }
        if self.infos.len() >= INFOS {
            self.infos.clear();
        }
        self.infos.insert(n, info.clone());
        Ok(info)
    }

    /// The names in folder `n`.
    fn list(&mut self, n: u64) -> Result<Vec<Entry>> {
        if let Some(i) = self.listings.iter().position(|(d, _)| *d == n) {
            let l = self.listings.remove(i);
            let out = l.1.clone();
            self.listings.push(l);
            return Ok(out);
        }
        if !self.info(n)?.dir {
            return Err(Error::NotDir);
        }
        let list = self.attrs(n)?;
        let mut out = Vec::new();
        let Some(root) = list.iter().find(|a| a.ty == AT_INDEX_ROOT && a.name == I30) else {
            // A junction or such: a folder with nothing of its own.
            return Ok(out);
        };
        let root = root.resident.clone().unwrap_or_default();
        if root.len() < 0x20 {
            return Err(Error::Corrupt);
        }
        let block = le32(&root, 8) as usize;
        let start = 0x10 + le32(&root, 0x10) as usize;
        let end = (0x10 + le32(&root, 0x14) as usize).min(root.len());
        entries(&root, start, end, &mut out)?;
        let alloc = merge(list.iter().filter(|a| a.ty == AT_INDEX_ALLOC && a.name == I30))?;
        if alloc.size > 0 {
            if !(512..=65536).contains(&block) || !block.is_power_of_two() {
                return Err(Error::Corrupt);
            }
            let bitmap = list
                .iter()
                .find(|a| a.ty == AT_BITMAP && a.name == I30)
                .map(|a| match &a.resident {
                    Some(v) => Ok(v.clone()),
                    None => {
                        let d = Data { runs: a.runs.clone(), size: a.size, init: a.init, ..Data::default() };
                        self.read_all_data(&d)
                    }
                })
                .transpose()?;
            let mut buf = vec![0u8; block];
            for b in 0..alloc.size / block as u64 {
                if let Some(bm) = &bitmap {
                    if !bit(bm, b as usize) {
                        continue;
                    }
                }
                self.read_data(u64::MAX, &alloc, b * block as u64, &mut buf)?;
                if fixup(&mut buf, b"INDX").is_err() {
                    if bitmap.is_none() {
                        continue;
                    }
                    return Err(Error::Corrupt);
                }
                let start = 0x18 + le32(&buf, 0x18) as usize;
                let end = (0x18 + le32(&buf, 0x1C) as usize).min(block);
                entries(&buf, start, end, &mut out)?;
            }
        }
        // The volume's own files are not shown.
        out.retain(|e| e.rec >= FIRST_USER);
        if self.listings.len() >= LISTINGS {
            self.listings.remove(0);
        }
        self.listings.push((n, out.clone()));
        Ok(out)
    }

    fn same(&self, a: &str, b: &str) -> bool {
        if a.len() == b.len() && a.eq_ignore_ascii_case(b) {
            return true;
        }
        let up = |u: u16| self.upcase.get(u as usize).copied().unwrap_or(u);
        a.encode_utf16().map(up).eq(b.encode_utf16().map(up))
    }
}

const I30: [u16; 4] = [b'$' as u16, b'I' as u16, b'3' as u16, b'0' as u16];

impl<D: BlockDevice> FileSystem for NtfsFs<D> {
    fn kind(&self) -> &'static str {
        "NTFS"
    }

    fn label(&self) -> String {
        self.label.clone()
    }

    fn read_only(&self) -> bool {
        self.rw.is_none()
    }

    fn space(&self) -> (u64, u64) {
        (self.geo.clusters * self.geo.cluster, self.free * self.geo.cluster)
    }

    fn sync(&mut self) -> Result<()> {
        self.flush_rw(true)
    }

    fn write_back(&mut self) -> Result<()> {
        self.flush_rw(false)
    }

    fn trim(&mut self, keep: usize) -> u64 {
        self.listings.clear();
        self.infos.clear();
        self.unit = None;
        self.dev.trim(keep)
    }

    fn node(&mut self, id: NodeId) -> Result<Node> {
        let n = rec_of(id);
        let info = self.info(n)?;
        let mut flags = 0;
        if info.attrs & FA_HIDDEN != 0 {
            flags |= justfs::FLAG_HIDDEN;
        }
        if info.attrs & FA_SYSTEM != 0 {
            flags |= justfs::FLAG_SYSTEM;
        }
        if info.attrs & FA_READONLY != 0 {
            flags |= justfs::FLAG_READONLY;
        }
        Ok(Node {
            kind: if info.dir { Kind::Dir } else { Kind::File },
            flags,
            mode: 0,
            parent: if n == REC_ROOT { ROOT } else { id_of(info.parent) },
            size: info.size,
            created: info.created,
            modified: info.modified,
            extents: [Extent::default(); DIRECT_EXTENTS],
            extent_count: 0,
            indirect: 0,
        })
    }

    fn read(&mut self, id: NodeId, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let n = rec_of(id);
        let d = match self.last.take() {
            Some((f, d)) if f == n => d,
            _ => {
                if self.info(n)?.dir {
                    return Err(Error::IsDir);
                }
                match self.data(n, AT_DATA, &[]) {
                    Ok(d) => d,
                    Err(Error::NotFound) => Data::default(),
                    Err(e) => return Err(e),
                }
            }
        };
        let r = self.read_data(n, &d, offset, buf);
        self.last = Some((n, d));
        r
    }

    fn write(&mut self, id: NodeId, offset: u64, data: &[u8]) -> Result<usize> {
        if self.rw.is_none() {
            return Err(Error::ReadOnly);
        }
        self.change(rec_of(id), offset, data, None)
    }

    fn truncate(&mut self, id: NodeId, size: u64) -> Result<()> {
        if self.rw.is_none() {
            return Err(Error::ReadOnly);
        }
        self.change(rec_of(id), 0, &[], Some(size)).map(|_| ())
    }

    fn read_dir(&mut self, dir: NodeId) -> Result<Vec<DirEntry>> {
        let list = self.list(rec_of(dir))?;
        Ok(list
            .into_iter()
            .filter(|e| e.rec < u32::MAX as u64 - 1)
            .map(|e| DirEntry { name: e.name, node: id_of(e.rec), kind: if e.dir { Kind::Dir } else { Kind::File } })
            .collect())
    }

    fn find(&mut self, dir: NodeId, name: &str) -> Result<NodeId> {
        let list = self.list(rec_of(dir))?;
        // An exact name first: names that differ only in case can both be
        // there (written by POSIX programs).
        if let Some(e) = list.iter().find(|e| e.name == name) {
            return Ok(id_of(e.rec));
        }
        list.iter().find(|e| self.same(&e.name, name)).map(|e| id_of(e.rec)).ok_or(Error::NotFound)
    }

    fn create(&mut self, dir: NodeId, name: &str, kind: Kind) -> Result<NodeId> {
        if self.rw.is_none() {
            return Err(Error::ReadOnly);
        }
        self.create_node(rec_of(dir), name, kind).map(id_of)
    }

    fn remove(&mut self, dir: NodeId, name: &str) -> Result<()> {
        if self.rw.is_none() {
            return Err(Error::ReadOnly);
        }
        self.remove_node(rec_of(dir), name)
    }

    fn rename(&mut self, dir: NodeId, name: &str, new_dir: NodeId, new_name: &str) -> Result<()> {
        if self.rw.is_none() {
            return Err(Error::ReadOnly);
        }
        self.rename_node(rec_of(dir), name, rec_of(new_dir), new_name)
    }
}

// ----------------------------------------------------------------------------
// Records, attributes, runs

/// Puts back the bytes the update sequence keeps of each 512-byte stride
/// of a record (`FILE`) or index block (`INDX`).
fn fixup(buf: &mut [u8], magic: &[u8; 4]) -> Result<()> {
    if buf.len() < 0x30 || &buf[..4] != magic {
        return Err(Error::Corrupt);
    }
    let at = le16(buf, 4) as usize;
    let count = le16(buf, 6) as usize;
    if count == 0 || at + count * 2 > buf.len() || (count - 1) * 512 > buf.len() {
        return Err(Error::Corrupt);
    }
    let usn = [buf[at], buf[at + 1]];
    for i in 1..count {
        let end = i * 512 - 2;
        if buf[end..end + 2] != usn {
            return Err(Error::Corrupt); // torn write
        }
        buf[end] = buf[at + 2 * i];
        buf[end + 1] = buf[at + 2 * i + 1];
    }
    Ok(())
}

fn attrs_of(rec: &[u8]) -> Result<Vec<Attr>> {
    let mut out = Vec::new();
    let mut at = le16(rec, 0x14) as usize;
    let used = (le32(rec, 0x18) as usize).min(rec.len());
    while at + 8 <= used {
        let ty = le32(rec, at);
        if ty == AT_END {
            break;
        }
        let len = le32(rec, at + 4) as usize;
        if len < 0x18 || at + len > used {
            return Err(Error::Corrupt);
        }
        out.push(parse_attr(&rec[at..at + len])?);
        at += len;
    }
    Ok(out)
}

/// One attribute, `a` all its bytes.
fn parse_attr(a: &[u8]) -> Result<Attr> {
    if a.len() < 0x18 {
        return Err(Error::Corrupt);
    }
    let ty = le32(a, 0);
    let len = a.len();
    let name_len = a[9] as usize;
    let name_at = le16(a, 0x0A) as usize;
    if name_at + name_len * 2 > len {
        return Err(Error::Corrupt);
    }
    let name: Vec<u16> = a[name_at..name_at + name_len * 2].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let flags = le16(a, 0x0C);
    Ok(if a[8] == 0 {
        let vlen = le32(a, 0x10) as usize;
        let vat = le16(a, 0x14) as usize;
        if vat + vlen > len {
            return Err(Error::Corrupt);
        }
        Attr {
            ty,
            name,
            resident: Some(a[vat..vat + vlen].to_vec()),
            start_vcn: 0,
            runs: Vec::new(),
            size: vlen as u64,
            init: vlen as u64,
            unit: 0,
            flags,
        }
    } else {
        if len < 0x40 {
            return Err(Error::Corrupt);
        }
        let start_vcn = le64(a, 0x10);
        let runs_at = le16(a, 0x20) as usize;
        if runs_at > len {
            return Err(Error::Corrupt);
        }
        let cu = le16(a, 0x22);
        Attr {
            ty,
            name,
            resident: None,
            start_vcn,
            runs: runlist(&a[runs_at..], start_vcn)?,
            size: le64(a, 0x30),
            init: le64(a, 0x38),
            unit: if cu != 0 && cu < 16 && flags & 0x00FF != 0 { 1 << cu } else { 0 },
            flags,
        }
    })
}

/// The pieces of one attribute (spread over records when long) as one.
fn merge<'a>(pieces: impl Iterator<Item = &'a Attr>) -> Result<Data> {
    let mut pieces: Vec<&Attr> = pieces.collect();
    pieces.sort_by_key(|a| a.start_vcn);
    let mut d = Data::default();
    for (i, a) in pieces.iter().enumerate() {
        if i == 0 {
            d.size = a.size;
            d.init = a.init;
            d.unit = a.unit;
            d.encrypted = a.flags & 0x4000 != 0;
            if let Some(v) = &a.resident {
                d.resident = Some(v.clone());
                return Ok(d);
            }
        }
        d.runs.extend_from_slice(&a.runs);
    }
    d.init = d.init.min(d.size);
    Ok(d)
}

fn runlist(b: &[u8], start_vcn: u64) -> Result<Vec<Run>> {
    let mut out = Vec::new();
    let mut vcn = start_vcn;
    let mut lcn: i64 = 0;
    let mut i = 0;
    while i < b.len() && b[i] != 0 {
        let h = b[i];
        let (ll, ol) = ((h & 0x0F) as usize, (h >> 4) as usize);
        i += 1;
        if ll == 0 || ll > 8 || ol > 8 || i + ll + ol > b.len() {
            return Err(Error::Corrupt);
        }
        let mut len = 0u64;
        for k in 0..ll {
            len |= (b[i + k] as u64) << (8 * k);
        }
        i += ll;
        let at = if ol == 0 {
            None
        } else {
            let mut delta = 0i64;
            for k in 0..ol {
                delta |= (b[i + k] as i64) << (8 * k);
            }
            // Sign-extend.
            let shift = 64 - 8 * ol as u32;
            delta = (delta << shift) >> shift;
            lcn = lcn.checked_add(delta).ok_or(Error::Corrupt)?;
            if lcn < 0 {
                return Err(Error::Corrupt);
            }
            Some(lcn as u64)
        };
        i += ol;
        out.push(Run { vcn, len, lcn: at });
        vcn = vcn.checked_add(len).ok_or(Error::Corrupt)?;
    }
    Ok(out)
}

fn find_run(runs: &[Run], vcn: u64) -> Option<&Run> {
    let i = runs.partition_point(|r| r.vcn + r.len <= vcn);
    runs.get(i).filter(|r| r.vcn <= vcn)
}

/// The names of an index node, its entries from `start` to `end`.
fn entries(b: &[u8], start: usize, end: usize, out: &mut Vec<Entry>) -> Result<()> {
    let mut at = start;
    while at + 0x10 <= end {
        let len = le16(b, at + 8) as usize;
        let key = le16(b, at + 0x0A) as usize;
        let flags = le16(b, at + 0x0C);
        if flags & 2 != 0 {
            break; // the last entry: no name, maybe a child
        }
        if len < 0x10 || at + len > end || 0x10 + key > len {
            return Err(Error::Corrupt);
        }
        let k = &b[at + 0x10..at + 0x10 + key];
        if k.len() >= 0x42 {
            let n = k[0x40] as usize;
            if 0x42 + 2 * n <= k.len() && k[0x41] != NS_DOS {
                out.push(Entry { name: utf16(&k[0x42..0x42 + 2 * n]), rec: le64(b, at) & REF_MASK, dir: le32(k, 0x38) & FA_DIR != 0 });
            }
        }
        at += len;
    }
    Ok(())
}

/// Decompresses one compression unit (LZNT1: chunks of 4096 bytes, each
/// stored or compressed).
fn lznt1(src: &[u8], size: usize) -> Result<Vec<u8>> {
    let mut out: Vec<u8> = Vec::with_capacity(size);
    let mut i = 0;
    while i + 2 <= src.len() && out.len() < size {
        let h = le16(src, i) as usize;
        i += 2;
        if h == 0 {
            break;
        }
        let n = (h & 0x0FFF) + 1;
        if i + n > src.len() {
            return Err(Error::Corrupt);
        }
        let chunk = &src[i..i + n];
        i += n;
        let start = out.len();
        if h & 0x8000 == 0 {
            if out.len() + chunk.len() > size {
                return Err(Error::Corrupt);
            }
            out.extend_from_slice(chunk);
        } else {
            let mut j = 0;
            'chunk: while j < chunk.len() {
                let tags = chunk[j];
                j += 1;
                for bit in 0..8 {
                    if j >= chunk.len() {
                        break 'chunk;
                    }
                    if tags & (1 << bit) == 0 {
                        if out.len() - start >= 4096 || out.len() >= size {
                            return Err(Error::Corrupt);
                        }
                        out.push(chunk[j]);
                        j += 1;
                        continue;
                    }
                    if j + 2 > chunk.len() {
                        return Err(Error::Corrupt);
                    }
                    let t = le16(chunk, j) as usize;
                    j += 2;
                    let pos = out.len() - start;
                    if pos == 0 || pos >= 4096 {
                        return Err(Error::Corrupt);
                    }
                    // The longer the chunk so far, the more bits for the
                    // distance back.
                    let mut lg = 0;
                    let mut p = pos - 1;
                    while p >= 0x10 {
                        p >>= 1;
                        lg += 1;
                    }
                    let len = (t & (0x0FFF >> lg)) + 3;
                    let back = (t >> (12 - lg)) + 1;
                    if back > pos || pos + len > 4096 || out.len() + len > size {
                        return Err(Error::Corrupt);
                    }
                    for _ in 0..len {
                        let c = out[out.len() - back];
                        out.push(c);
                    }
                }
            }
        }
        // A chunk stands for 4096 bytes; what it leaves out is zeros.
        let got = out.len() - start;
        if got < 4096 && i + 2 <= src.len() && le16(src, i) != 0 {
            out.resize((start + 4096).min(size), 0);
        }
    }
    out.resize(size, 0);
    Ok(out)
}

// ----------------------------------------------------------------------------
// Small things

fn utf16(b: &[u8]) -> String {
    char::decode_utf16(b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])))
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

/// NTFS time (100 ns since 1601) as seconds since 2000.
fn time(t: u64) -> u64 {
    const FROM_1601_TO_2000: u64 = 11_644_473_600 + 946_684_800;
    (t / 10_000_000).saturating_sub(FROM_1601_TO_2000)
}

fn bit(map: &[u8], i: usize) -> bool {
    map.get(i / 8).is_some_and(|b| b & (1 << (i % 8)) != 0)
}

fn le16(b: &[u8], at: usize) -> u16 {
    b.get(at..at + 2).map_or(0, |s| u16::from_le_bytes([s[0], s[1]]))
}

fn le32(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map_or(0, |s| u32::from_le_bytes(s.try_into().unwrap()))
}

fn le64(b: &[u8], at: usize) -> u64 {
    b.get(at..at + 8).map_or(0, |s| u64::from_le_bytes(s.try_into().unwrap()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs() {
        // 0x18 clusters at 0x5634, then 0x10 sparse, then 8 at 0x5634-0x10.
        let b = [0x21, 0x18, 0x34, 0x56, 0x01, 0x10, 0x11, 0x08, 0xF0, 0x00];
        let r = runlist(&b, 0).unwrap();
        assert_eq!(r.len(), 3);
        assert_eq!((r[0].vcn, r[0].len, r[0].lcn), (0, 0x18, Some(0x5634)));
        assert_eq!((r[1].vcn, r[1].len, r[1].lcn), (0x18, 0x10, None));
        assert_eq!((r[2].vcn, r[2].len, r[2].lcn), (0x28, 8, Some(0x5624)));
        assert_eq!(find_run(&r, 0x20).unwrap().vcn, 0x18);
        assert!(find_run(&r, 0x30).is_none());
    }

    #[test]
    fn lznt1_chunks() {
        // "abcabcabc..." as one compressed chunk: 3 literals, then a copy
        // of 27 bytes from 3 back.
        let mut c = vec![0u8; 0];
        c.push(0b0000_1000);
        c.extend_from_slice(b"abc");
        // pos = 3: lg = 0, length 12 bits, distance 4 bits.
        let t: u16 = ((3 - 1) << 12) | (27 - 3);
        c.extend_from_slice(&t.to_le_bytes());
        let h: u16 = 0xB000 | (c.len() as u16 - 1);
        let mut src = h.to_le_bytes().to_vec();
        src.extend_from_slice(&c);
        let out = lznt1(&src, 8192).unwrap();
        assert_eq!(&out[..30], b"abcabcabcabcabcabcabcabcabcabc");
        assert!(out[30..].iter().all(|&b| b == 0));
    }

    #[test]
    fn lznt1_rejects_chunk_overflow() {
        // A crafted compressed chunk that tries to emit > 4096 bytes via
        // back-references (which previously overflowed pos >= 4096 and
        // underflowed 12 - lg).
        let mut c = Vec::new();
        // 1 literal 'a', then 7 back-refs of max length (4098 bytes at pos=1,
        // or repeated copies pushing pos past 4096).
        c.push(0b1111_1110);
        c.push(b'a');
        for _ in 0..7 {
            let t: u16 = 0x0FFF; // back = 1, max len
            c.extend_from_slice(&t.to_le_bytes());
        }
        let h: u16 = 0xB000 | (c.len() as u16 - 1);
        let mut src = h.to_le_bytes().to_vec();
        src.extend_from_slice(&c);
        assert_eq!(lznt1(&src, 65536), Err(Error::Corrupt));
    }
}
