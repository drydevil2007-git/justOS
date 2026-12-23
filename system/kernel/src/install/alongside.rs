//! Installing justOS next to what a GPT disk holds (Windows), erasing
//! nothing: the system volume goes in a new partition, in the disk's free
//! space (made in Windows by shrinking C:); the UEFI loader and the two
//! system slots go in the EFI system partition that is there, the loader in
//! `\EFI\JUSTOS\BOOTX64.EFI`, BOOT.CTL and the slots in `\JUSTOS`, as on a
//! disk of justOS's own; the firmware gets a boot entry "justOS", last in
//! its order, so the computer still starts Windows by itself and justOS is
//! one choice of its boot menu.
//!
//! The order keeps Windows safe at every step: the new volume is written
//! and checked where no partition is yet; then the files in the EFI
//! partition (its tables first, then its folders); then the new partition
//! in the GPT (the copy at the end of the disk first, then the main one);
//! last the protective MBR gets justOS's boot table (BOOT.CTL's sector, for
//! updates, and the disk's signature, by which the kernel finds its system
//! volume), in bytes the firmware never reads; and the boot entry. Stopped
//! before the GPT is written, the disk is as it was, with some files more
//! in the EFI partition (the next attempt replaces them).

use super::fat32::{self, Fat32};
use super::*;
use crate::efi;

const ESP_TYPE: [u8; 16] = [0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B];
const JUSTFS_TYPE: [u8; 16] = *b"justOS-JustFS-1\0";
const LOADER_PATH: &str = "\\EFI\\JUSTOS\\BOOTX64.EFI";
/// In `\JUSTOS`: the MBR's code and stage 2 (whole sectors), which a disk
/// next to Windows does not start with.
const LOADERS: &str = "LOADERS.BIN";

/// From a disk justOS was installed on next to Windows (the one it started
/// from): the MBR's code, stage 2 and the UEFI loader, out of its EFI
/// partition.
pub fn boot_files_of(disk: &Arc<Disk>) -> Result<(Vec<u8>, Vec<u8>, Vec<u8>, Vec<Vec<u8>>), String> {
    let gpt = Gpt::read(disk)?;
    let (_, lba, sectors, _) = gpt.esp_units(disk).ok_or("il disco di avvio non ha la partizione EFI")?;
    let esp = view(disk, lba, sectors).ok_or("la partizione EFI esce dal disco")?;
    let mut fat = Fat32::open(EspIo(esp.clone()), sectors, fat_stamp())?;
    let mut read = |path: &str| -> Result<Vec<u8>, String> {
        let e = fat.lookup(path)?.ok_or_else(|| format!("nella partizione EFI manca {path}"))?;
        let mut b = vec![0u8; (e.size as usize).next_multiple_of(SECTOR)];
        rd(&esp, fat.lba(e.cluster), &mut b)?;
        b.truncate(e.size as usize);
        Ok(b)
    };
    let loaders = read(&format!("JUSTOS/{LOADERS}"))?;
    let efi = read("EFI/JUSTOS/BOOTX64.EFI")?;
    let shim = super::shim_files(|name| read(&super::shim_path("EFI/JUSTOS", name)).ok())?;
    if loaders.len() < 2 * SECTOR || loaders.len() % SECTOR != 0 {
        return Err(format!("{LOADERS} non è valido"));
    }
    Ok((loaders[..SECTOR].to_vec(), loaders[SECTOR..].to_vec(), efi, shim))
}
/// The boot entry's name in the firmware's menu.
pub const ENTRY: &str = "justOS";

/// A GPT, both copies checked.
struct Gpt {
    primary: Vec<u8>,
    backup: Vec<u8>,
    backup_lba: u64,
    table: Vec<u8>,
    count: usize,
    esize: usize,
}

fn le64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

impl Gpt {
    fn read(disk: &Arc<Disk>) -> Result<Gpt, String> {
        let bad = || String::from("la tabella delle partizioni (GPT) del disco non è integra: non la tocco");
        // The table counts in the disk's sectors; rd and wr in units of
        // 512 bytes.
        let per = disk.units_per_sector();
        let mut primary = vec![0u8; SECTOR];
        rd(disk, per, &mut primary)?;
        let header_ok = |h: &[u8]| {
            let size = get32(h, 12) as usize;
            if &h[..8] != b"EFI PART" || !(92..=SECTOR).contains(&size) {
                return false;
            }
            let mut c = h[..size].to_vec();
            c[16..20].fill(0);
            justzip::crc32(&c) == get32(h, 16)
        };
        if !header_ok(&primary) {
            return Err(bad());
        }
        let count = get32(&primary, 80) as usize;
        let esize = get32(&primary, 84) as usize;
        if !(1..=1024).contains(&count) || esize != 128 {
            return Err(bad());
        }
        let bytes = (count * esize).div_ceil(SECTOR) * SECTOR;
        let mut table = vec![0u8; bytes];
        rd(disk, le64(&primary, 72).checked_mul(per).ok_or_else(bad)?, &mut table)?;
        if justzip::crc32(&table[..count * esize]) != get32(&primary, 88) {
            return Err(bad());
        }
        let backup_lba = le64(&primary, 32);
        if backup_lba >= disk.sectors || backup_lba < 2 {
            return Err(bad());
        }
        let mut backup = vec![0u8; SECTOR];
        rd(disk, backup_lba * per, &mut backup)?;
        if !header_ok(&backup) || get32(&backup, 88) != get32(&primary, 88) || le64(&backup, 24) != backup_lba {
            return Err(String::from("la copia di riserva della GPT non corrisponde: sistemala prima con Windows (o con un programma per le partizioni)"));
        }
        Ok(Gpt { primary, backup, backup_lba, table, count, esize })
    }

    fn entry(&self, i: usize) -> &[u8] {
        &self.table[i * self.esize..(i + 1) * self.esize]
    }

    /// The EFI system partition: (index, first sector, sectors, its GUID).
    fn esp(&self) -> Option<(usize, u64, u64, [u8; 16])> {
        (0..self.count).map(|i| (i, self.entry(i))).find(|(_, e)| e[..16] == ESP_TYPE).map(|(i, e)| {
            let (first, last) = (le64(e, 32), le64(e, 40));
            (i, first, last.saturating_sub(first) + 1, e[16..32].try_into().unwrap())
        })
    }

    /// The same with its place in units of 512 bytes.
    fn esp_units(&self, disk: &Disk) -> Option<(usize, u64, u64, [u8; 16])> {
        let per = disk.units_per_sector();
        self.esp().and_then(|(i, first, n, guid)| Some((i, first.checked_mul(per)?, n.checked_mul(per)?, guid)))
    }

    fn free_entry(&self) -> Option<usize> {
        (0..self.count).find(|&i| self.entry(i)[..16].iter().all(|&b| b == 0))
    }

    /// Writes both copies with the table changed: the backup first.
    fn write(&mut self, disk: &Arc<Disk>) -> Result<(), String> {
        let per = disk.units_per_sector();
        let crc = justzip::crc32(&self.table[..self.count * self.esize]);
        for h in [&mut self.backup, &mut self.primary] {
            put32(h, 88, crc);
            put32(h, 16, 0);
            let size = get32(h, 12) as usize;
            let c = justzip::crc32(&h[..size]);
            put32(h, 16, c);
        }
        wr(disk, le64(&self.backup, 72) * per, &self.table)?;
        wr(disk, self.backup_lba * per, &self.backup)?;
        flush(disk)?;
        wr(disk, le64(&self.primary, 72) * per, &self.table)?;
        wr(disk, per, &self.primary)?;
        flush(disk)?;
        let again = Gpt::read(disk)?;
        if again.table != self.table {
            return Err(String::from("la GPT riletta non corrisponde: il disco ha problemi"));
        }
        Ok(())
    }
}

/// The EFI partition, for the FAT32 writer.
struct EspIo(Arc<Disk>);

impl fat32::Io for EspIo {
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), String> {
        rd(&self.0, lba, buf)
    }

    fn write(&mut self, lba: u64, buf: &[u8]) -> Result<(), String> {
        wr(&self.0, lba, buf)
    }
}

fn fat_stamp() -> (u16, u16) {
    let t = crate::time::from_epoch(crate::time::now());
    let date = (((t.year.saturating_sub(1980)) as u16) << 9) | ((t.month as u16) << 5) | t.day as u16;
    let time = ((t.hour as u16) << 11) | ((t.min as u16) << 5) | (t.sec as u16 / 2);
    (date, time)
}

/// What the installation next to Windows needs on this disk, checked
/// without writing: the free space it goes in (in units of 512 bytes), or
/// why not.
pub fn check(t: &Target) -> Result<(u64, u64), String> {
    if t.disk.readonly {
        return Err(String::from("il disco è protetto da scrittura"));
    }
    if t.disk.sector_size as usize != SECTOR && t.disk.sector_size != 4096 {
        return Err(format!("il disco ha settori da {} byte", t.disk.sector_size));
    }
    let gpt = Gpt::read(&t.disk)?;
    if gpt.esp().is_none() {
        return Err(String::from("il disco non ha una partizione EFI: Windows non vi è installato in modalità UEFI"));
    }
    let (first, sectors) = t.free.ok_or("sul disco non c'è spazio libero: fanne in Windows, riducendo C: con Gestione disco")?;
    let need = (super::used() * 11 / 10 + ROOM) * 129 / 128;
    if sectors * (SECTOR as u64) < need {
        return Err(format!(
            "lo spazio libero sul disco è {}, ne servono almeno {}: fanne di più in Windows, riducendo C: con Gestione disco",
            size_text(sectors * SECTOR as u64),
            size_text(need)
        ));
    }
    Ok((first, sectors))
}

/// The installation. `report` as for [`install`](super::install). Returns
/// the version installed and the boot entry's number.
pub fn run(name: &str, code: &str, report: &mut dyn FnMut(&Progress)) -> Result<(String, u16), Failure> {
    let early = |e: String| Failure::new(e, false);
    let t = targets()
        .into_iter()
        .find(|t| t.disk.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| early(format!("{name} non è un disco su cui installare justOS")))?;
    if !t.code.eq_ignore_ascii_case(code) {
        return Err(early(format!("il codice di conferma per {} non è {code}: il disco è cambiato o il codice è sbagliato", t.disk.name)));
    }
    if !efi::available() {
        return Err(early(String::from(
            "per installare accanto a Windows justOS deve essere avviato in modalità UEFI (con il caricatore UEFI, che dà accesso alle voci di avvio del firmware)",
        )));
    }
    let (part_lba, part_sectors) = check(&t).map_err(early)?;
    let part_sectors = part_sectors / 8 * 8;
    crate::info!("install", "installing justOS {} on {} next to what is there, in {} of free space", crate::VERSION, t.disk.name, size_text(part_sectors * SECTOR as u64));
    let boot = boot_files().map_err(early)?;
    // The BIOS loaders, which this disk does not start with: kept for
    // installing justOS from here onto another disk.
    let mut loaders = boot.stage1.clone();
    loaders.extend_from_slice(&boot.stage2);
    let mut items = walk().map_err(early)?;
    let disk = t.disk.clone();
    let per = disk.units_per_sector();

    // The EFI partition: planned in memory, so that too little room there
    // stops everything before anything is written.
    let mut gpt = Gpt::read(&disk).map_err(early)?;
    let (esp_index, esp_lba, esp_sectors, esp_guid) = gpt.esp_units(&disk).ok_or_else(|| early(String::from("la partizione EFI è sparita")))?;
    if !esp_lba.checked_add(esp_sectors).is_some_and(|e| e <= u32::MAX as u64) {
        return Err(early(String::from("la partizione EFI supera il limite LBA a 32 bit")));
    }
    let slot_bytes = boot.slot_sectors * SECTOR as u64;
    let esp = view(&disk, esp_lba, esp_sectors).ok_or_else(|| early(String::from("la partizione EFI esce dal disco")))?;
    let mut fat = Fat32::open(EspIo(esp.clone()), esp_sectors, fat_stamp()).map_err(early)?;
    let root = fat.root;
    let plan = (|| -> Result<_, String> {
        fat.remove(root, "JUSTOS")?;
        let efi_dir = fat.mkdir(root, "EFI")?;
        fat.remove(efi_dir, "JUSTOS")?;
        let j = fat.mkdir(root, "JUSTOS")?;
        let a = fat.create(j, "SLOTA.BIN", slot_bytes as u32)?;
        let b = fat.create(j, "SLOTB.BIN", slot_bytes as u32)?;
        let ctl = fat.create(j, "BOOT.CTL", SECTOR as u32)?;
        let loaders = fat.create(j, LOADERS, loaders.len() as u32)?;
        let ej = fat.mkdir(efi_dir, "JUSTOS")?;
        let loader = fat.create(ej, "BOOTX64.EFI", boot.efi.len() as u32)?;
        let mut shim = Vec::new();
        for (name, data) in super::SHIM_FILES.iter().zip(&boot.shim) {
            let dir = if name.ends_with(".CER") { j } else { ej };
            shim.push(fat.create(dir, name, data.len() as u32)?);
        }
        Ok((a, b, ctl, loaders, loader, shim))
    })();
    let (a_at, b_at, ctl_at, loaders_at, efi_at, shim_at) = plan.map_err(|e| {
        early(format!("{e}: la partizione EFI ha {} liberi, ne servono circa {}", size_text(fat.free_clusters() as u64 * fat.cluster_bytes()), size_text(2 * slot_bytes + boot.efi.len() as u64)))
    })?;
    let part_slot = gpt.free_entry().ok_or_else(|| early(String::from("la GPT del disco non ha più posti per una partizione")))?;

    // The disk's signature: the one the protective MBR has, unless another
    // disk (or the one started from) has it too.
    let mut mbr = vec![0u8; SECTOR];
    rd(&disk, 0, &mut mbr).map_err(early)?;
    let taken: Vec<u32> = block::list().iter().filter(|d| !Arc::ptr_eq(d, &disk)).filter_map(|d| block::signature(d)).collect();
    let mut sig = get32(&mbr, 0x1B8);
    while sig == 0 || sig == crate::boot_disk_id() || taken.contains(&sig) {
        sig = crate::rand::u64() as u32;
    }

    let part = view(&disk, part_lba, part_sectors).ok_or_else(|| early(String::from("lo spazio libero esce dal disco")))?;
    let blocks = part_sectors * SECTOR as u64 / BLOCK_SIZE as u64;
    let (nodes_from, nodes_to) = node_table(blocks);
    let sys_bytes: u64 = items.iter().filter(|i| i.kind == Kind::File && !i.apps).map(|i| i.size).sum();
    let app_bytes: u64 = items.iter().filter(|i| i.kind == Kind::File && i.apps).map(|i| i.size).sum();
    let table_sectors = (nodes_to - nodes_from) * (BLOCK_SIZE / SECTOR) as u64;
    let mut efi_bin = boot.efi.clone();
    efi_bin.resize(efi_bin.len().next_multiple_of(SECTOR), 0);
    let mut m = Meter { report, p: Progress::default(), totals: [table_sectors * SECTOR as u64, sys_bytes, app_bytes, sys_bytes + app_bytes, 2 * boot.slot.len() as u64 + efi_bin.len() as u64], last: 0 };

    let result = (|| -> Result<u16, String> {
        // 1-3. The system volume, in the free space.
        m.phase(0);
        fill_volume(&disk, &part, &mut items, &boot, &mut m, 0)?;

        // 4. The EFI partition: the slots (each header last), the loader,
        //    BOOT.CTL; then its tables and folders.
        m.phase(4);
        m.item("partizione EFI");
        let mut written = 0u64;
        for slot_at in [a_at, b_at] {
            let mut off = SECTOR;
            while off < boot.slot.len() {
                let n = (boot.slot.len() - off).min(CHUNK);
                wr(&esp, slot_at + (off / SECTOR) as u64, &boot.slot[off..off + n])?;
                off += n;
                m.update(written + off as u64, false);
            }
            wr(&esp, slot_at, &boot.slot[..SECTOR])?;
            written += boot.slot.len() as u64;
        }
        wr(&esp, efi_at, &efi_bin)?;
        written += efi_bin.len() as u64;
        for (at, data) in shim_at.iter().zip(&boot.shim) {
            let mut data = data.clone();
            data.resize(data.len().next_multiple_of(SECTOR), 0);
            wr(&esp, *at, &data)?;
        }
        wr(&esp, loaders_at, &loaders)?;
        let mut ctl = vec![0u8; SECTOR];
        ctl[..8].copy_from_slice(b"ARCCTL01");
        put32(&mut ctl, 0x08, (esp_lba + a_at) as u32);
        put32(&mut ctl, 0x0C, (esp_lba + b_at) as u32);
        put32(&mut ctl, 0x10, boot.slot_sectors as u32);
        ctl[0x16] = 0b11;
        put32(&mut ctl, 0x18, 1);
        put32(&mut ctl, 0x1C, sig);
        let s = sum(&ctl);
        put32(&mut ctl, 0x1FC, s.wrapping_neg());
        wr(&esp, ctl_at, &ctl)?;
        flush(&disk)?;
        fat.flush()?;
        flush(&disk)?;
        m.update(written, true);

        // Read back, the files found again through the folders.
        m.item("controllo della partizione EFI");
        let mut again = Fat32::open(EspIo(esp.clone()), esp_sectors, fat_stamp())?;
        let mut back_of = |path: &str, len: usize| -> Result<Vec<u8>, String> {
            let e = again.lookup(path)?.ok_or_else(|| format!("{path} non si ritrova nella partizione EFI"))?;
            if e.size as usize != len {
                return Err(format!("{path}: la dimensione riletta non corrisponde"));
            }
            let mut b = vec![0u8; len.next_multiple_of(SECTOR)];
            rd(&esp, again.lba(e.cluster), &mut b)?;
            b.truncate(len);
            Ok(b)
        };
        if back_of("EFI/JUSTOS/BOOTX64.EFI", boot.efi.len())? != boot.efi {
            return Err(String::from("il caricatore UEFI riletto non corrisponde: il disco ha problemi"));
        }
        for (name, data) in super::SHIM_FILES.iter().zip(&boot.shim) {
            let path = super::shim_path("EFI/JUSTOS", name);
            if back_of(&path, data.len())? != *data {
                return Err(format!("{path} riletto non corrisponde: il disco ha problemi"));
            }
        }
        if back_of(&format!("JUSTOS/{LOADERS}"), loaders.len())? != loaders {
            return Err(String::from("i caricatori BIOS riletti non corrispondono"));
        }
        if back_of("JUSTOS/BOOT.CTL", SECTOR)? != ctl {
            return Err(String::from("BOOT.CTL riletto non corrisponde"));
        }
        for name in ["JUSTOS/SLOTA.BIN", "JUSTOS/SLOTB.BIN"] {
            let back = back_of(name, slot_bytes as usize)?;
            if Slot::check(&back).map(|s| s.sha256) != Ok(boot.info.sha256) {
                return Err(String::from("uno slot di sistema riletto non corrisponde: il disco ha problemi"));
            }
        }

        // The partition, in both GPT copies.
        m.item("tabella delle partizioni");
        let mut guid = [0u8; 16];
        crate::rand::fill(&mut guid);
        guid[7] = (guid[7] & 0x0F) | 0x40;
        guid[8] = (guid[8] & 0x3F) | 0x80;
        let e = &mut gpt.table[part_slot * gpt.esize..(part_slot + 1) * gpt.esize];
        e.fill(0);
        e[..16].copy_from_slice(&JUSTFS_TYPE);
        e[16..32].copy_from_slice(&guid);
        e[32..40].copy_from_slice(&(part_lba / per).to_le_bytes());
        e[40..48].copy_from_slice(&((part_lba + part_sectors) / per - 1).to_le_bytes());
        for (i, w) in "justOS".encode_utf16().enumerate() {
            e[56 + 2 * i..58 + 2 * i].copy_from_slice(&w.to_le_bytes());
        }
        gpt.write(&disk)?;

        // The boot table in the protective MBR: only bytes of its boot
        // code, which a UEFI firmware never runs, and the signature.
        put32(&mut mbr, 0x18C, (esp_lba + ctl_at) as u32);
        mbr[0x190..0x194].copy_from_slice(b"ARCB");
        mbr[0x194..0x196].fill(0);
        put32(&mut mbr, 0x1B8, sig);
        wr(&disk, 0, &mbr)?;
        flush(&disk)?;
        let mut back = vec![0u8; SECTOR];
        rd(&disk, 0, &mut back)?;
        if back != mbr {
            return Err(String::from("l'MBR riletto non corrisponde: il disco ha problemi"));
        }
        if let Err(e) = block::rescan(&disk) {
            crate::warn!("install", "{}: partitions not read again: {e}", disk.name);
        }

        // The firmware's boot entry.
        m.item("voce di avvio");
        let option = efi::load_option(ENTRY, esp_index as u32 + 1, esp_lba / per, esp_sectors / per, &esp_guid, LOADER_PATH);
        efi::add_boot_entry(ENTRY, &option).map_err(|e| {
            format!("justOS è installato, ma il firmware non ha accettato la voce di avvio ({e}): avvialo dal menu di avvio del computer scegliendo il file {LOADER_PATH}")
        })
    })();
    super::extra::close();
    match result {
        Ok(n) => {
            // The next start (the restart the installer offers) opens
            // justOS; the ones after start what started before.
            if let Err(e) = efi::set_boot_next(n) {
                crate::warn!("install", "BootNext not set: {e}");
            }
            m.finish();
            crate::info!("install", "justOS {} installed on {} next to what was there: boot entry Boot{n:04X}", boot.info.version, disk.name);
            Ok((boot.info.version.clone(), n))
        }
        Err(e) => {
            let e = if block::find(&disk.name).is_none() { format!("il disco «{}» è stato scollegato durante l'installazione", t.name) } else { e };
            crate::warn!("install", "{}: {e}", disk.name);
            Err(Failure::new(e, false))
        }
    }
}
