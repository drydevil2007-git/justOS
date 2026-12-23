//! Recovery after a power cut.
//!
//! Every change is written to the disk a block at a time, and a cache may
//! write them in any order. A power cut can leave the allocation bitmap
//! saying that blocks are free which a file still uses; the next file
//! written would then land on top of it. So the superblock says whether the
//! volume was closed cleanly (`sync` marks it so, the first change after
//! that marks it open again, each with a flush of the disk), and a volume
//! that was not is mounted by building the bitmap again from the nodes, the
//! one place that says what a file owns.
//!
//! A volume made before the mark existed has none, and is rebuilt once.

use super::*;

impl<D: BlockDevice> Fs<D> {
    /// Before the first change after a mount or a [`Fs::sync`]: writes the
    /// superblock as open and waits until it is on the disk, so that no
    /// block of the change can be there without it.
    pub(crate) fn mark_open(&mut self) -> Result<()> {
        self.flush_bitmap()?;
        if !self.clean {
            return Ok(());
        }
        self.clean = false;
        let done = self.write_superblock().and_then(|_| self.dev.flush());
        if done.is_err() {
            self.clean = true;
        }
        done
    }

    /// Writes the rebuilt allocation bitmap back to the disk if it has not
    /// been persisted yet.
    pub(crate) fn flush_bitmap(&mut self) -> Result<()> {
        if self.bitmap_dirty && !self.read_only() {
            for i in 0..self.sb.bitmap_blocks as u64 {
                self.write_bitmap_block(i)?;
            }
            self.bitmap_dirty = false;
        }
        Ok(())
    }

    /// Makes the bitmap, and the counters of free blocks and nodes, agree
    /// with the nodes. A node that cannot be read as it is, or that points
    /// outside the volume, owns nothing; only a failure of the disk is an
    /// error.
    pub(crate) fn rebuild_bitmap(&mut self) -> Result<()> {
        let total = self.sb.block_count;
        let data = self.sb.data_start as u64;
        let mut used = vec![0u8; self.bitmap.len()];
        let mut free_nodes = 0;
        mark(&mut used, 0, data, total);
        // Blocks past the end of the device are never free.
        for b in total..(used.len() as u64 * 8) {
            used[(b / 8) as usize] |= 1 << (b % 8);
        }
        let mut table = [0u8; BLOCK_SIZE];
        for id in 1..self.sb.node_count {
            if id == 1 || (id as usize).is_multiple_of(NODES_PER_BLOCK) {
                self.dev.read_block(self.node_location(id)?.0, &mut table)?;
            }
            let at = (id as usize % NODES_PER_BLOCK) * NODE_SIZE;
            let node = Node::decode(&table[at..at + NODE_SIZE]);
            if node.kind == Kind::Free {
                free_nodes += 1;
                continue;
            }
            if node.extent_count as usize > MAX_EXTENTS {
                continue;
            }
            let extents = match self.load_extents(&node) {
                Ok(extents) => extents,
                Err(Error::Io) => return Err(Error::Io),
                Err(_) => continue,
            };
            if node.indirect != 0 {
                mark(&mut used, node.indirect as u64, 1, total);
            }
            for e in extents {
                mark(&mut used, e.start as u64, e.len as u64, total);
            }
        }
        let ones: u64 = used.iter().map(|b| b.count_ones() as u64).sum();
        self.sb.free_blocks = (used.len() as u64 * 8).saturating_sub(ones);
        self.sb.free_nodes = free_nodes;
        self.bitmap = used;
        self.bitmap_dirty = true;
        self.alloc_hint = data;
        self.node_hint = 2;
        Ok(())
    }
}

/// Marks `len` blocks from `start` as used, if they lie inside the volume.
fn mark(used: &mut [u8], start: u64, len: u64, total: u64) {
    if start.saturating_add(len) > total {
        return;
    }
    for b in start..start + len {
        used[(b / 8) as usize] |= 1 << (b % 8);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(fs: &mut Fs<MemDisk>) -> u8 {
        let mut b = [0u8; BLOCK_SIZE];
        fs.device().read_block(0, &mut b).unwrap();
        b[STATE_AT]
    }

    fn with_file() -> Fs<MemDisk> {
        let mut fs = Fs::format(MemDisk::new(512), "T", &NoClock).unwrap();
        fs.write_file("a", &[7u8; 20_000]).unwrap();
        fs
    }

    #[test]
    fn the_mark_follows_the_changes() {
        let mut fs = Fs::format(MemDisk::new(512), "T", &NoClock).unwrap();
        assert_eq!(state(&mut fs), CLEAN);
        fs.write_file("a", b"x").unwrap();
        assert_eq!(state(&mut fs), OPEN);
        fs.sync().unwrap();
        assert_eq!(state(&mut fs), CLEAN);
        // Reading changes nothing.
        fs.read_file("a").unwrap();
        fs.sync().unwrap();
        assert_eq!(state(&mut fs), CLEAN);
        fs.create_dirs("d/e").unwrap();
        assert_eq!(state(&mut fs), OPEN);
    }

    #[test]
    fn an_open_volume_gets_its_bitmap_from_the_nodes() {
        let mut fs = with_file();
        assert_eq!(state(&mut fs), OPEN);
        // A cut that left the bitmap saying that everything is free.
        let first = fs.sb.bitmap_start as u64;
        let blocks = fs.sb.bitmap_blocks as u64;
        let mut disk = fs.into_device();
        for b in first..first + blocks {
            disk.write_block(b, &[0u8; BLOCK_SIZE]).unwrap();
        }
        let mut fs = Fs::mount(disk, &NoClock).unwrap();
        assert_eq!(fs.check().unwrap(), 0);
        for i in 0..100 {
            fs.write_file(&format!("later{i}"), &[9u8; 4096]).unwrap();
        }
        assert_eq!(fs.read_file("a").unwrap(), vec![7u8; 20_000]);
    }

    #[test]
    fn a_closed_volume_is_not_rebuilt() {
        let mut fs = with_file();
        fs.sync().unwrap();
        // Garbage in the bitmap is believed on a clean volume (as before).
        let first = fs.sb.bitmap_start as u64;
        let mut disk = fs.into_device();
        disk.write_block(first, &[0u8; BLOCK_SIZE]).unwrap();
        let mut fs = Fs::mount(disk, &NoClock).unwrap();
        assert_ne!(fs.check().unwrap(), 0);
    }

    #[test]
    fn a_volume_from_before_the_mark_is_rebuilt() {
        let mut fs = with_file();
        fs.sync().unwrap();
        let mut disk = fs.into_device();
        // As an older system left it: no mark, and a wrong bitmap.
        let mut b = [0u8; BLOCK_SIZE];
        disk.read_block(0, &mut b).unwrap();
        b[STATE_AT] = 0;
        disk.write_block(0, &b).unwrap();
        disk.write_block(1, &[0u8; BLOCK_SIZE]).unwrap();
        let mut fs = Fs::mount(disk, &NoClock).unwrap();
        assert_eq!(fs.check().unwrap(), 0);
        assert_eq!(fs.read_file("a").unwrap(), vec![7u8; 20_000]);
    }

    #[test]
    fn a_read_only_volume_is_rebuilt_in_memory_only() {
        let fs = with_file();
        let mut disk = fs.into_device();
        let before = disk.data.clone();
        disk.read_only = true;
        let mut fs = Fs::mount(disk, &NoClock).unwrap();
        assert_eq!(fs.check().unwrap(), 0);
        assert_eq!(fs.into_device().data, before);
    }

    #[test]
    fn rebuilt_bitmap_is_persisted_on_sync() {
        let fs = with_file();
        let first = fs.sb.bitmap_start as u64;
        let blocks = fs.sb.bitmap_blocks as u64;
        let mut disk = fs.into_device();
        for b in first..first + blocks {
            disk.write_block(b, &[0u8; BLOCK_SIZE]).unwrap();
        }
        let mut fs = Fs::mount(disk, &NoClock).unwrap();
        fs.sync().unwrap();
        let disk = fs.into_device();
        let mut fs = Fs::mount(disk, &NoClock).unwrap();
        assert_eq!(state(&mut fs), CLEAN);
        assert_eq!(fs.check().unwrap(), 0);
        for i in 0..20 {
            fs.write_file(&format!("new{i}"), &[9u8; 4096]).unwrap();
        }
        assert_eq!(fs.read_file("a").unwrap(), vec![7u8; 20_000]);
        assert_eq!(fs.check().unwrap(), 0);
    }
}
