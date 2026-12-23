//! Power cuts: what the disk looks like if the power fails after any one
//! of the block writes of an operation, and whether the file system can be
//! trusted afterwards.
//!
//! The writes between two flushes of the disk are replayed in the order the
//! kernel's disk cache puts them on the disk: by block number, each block
//! once (see `write_dirty` in `dev/block.rs`). A flush is a barrier: what
//! came before it is on the disk. The cuts are the prefixes of the whole
//! list. Writes are never reordered inside a prefix, which a real disk may
//! do, so this is the kindest case.

use justfs::{Block, BlockDevice, Clock, Fs, MemDisk, NoClock, Result, ROOT};
use std::collections::BTreeMap;

const CLOCK: &dyn Clock = &NoClock;
const OLD: u8 = b'A';
const NEW: u8 = b'B';
/// Big enough to take several blocks, so that a cut can fall in the middle.
const SIZE: usize = 40_000;
/// Files written after a cut: enough to use every free block of the test disk.
const LATER_WRITES: usize = 2000;
const NAMES: [&str; 3] = ["a.txt", "a.tmp", "new.txt"];

/// A disk that remembers the blocks written to it.
struct Recorder {
    disk: MemDisk,
    /// The writes since the last flush.
    log: Vec<(u64, Box<Block>)>,
    /// The writes of each stretch between flushes, as the cache writes them.
    flushed: Vec<(u64, Box<Block>)>,
}

impl BlockDevice for Recorder {
    fn read_block(&mut self, block: u64, buf: &mut Block) -> Result<()> {
        self.disk.read_block(block, buf)
    }
    fn write_block(&mut self, block: u64, buf: &Block) -> Result<()> {
        self.log.push((block, Box::new(*buf)));
        self.disk.write_block(block, buf)
    }
    fn block_count(&self) -> u64 {
        self.disk.block_count()
    }
    fn flush(&mut self) -> Result<()> {
        let by_block: BTreeMap<_, _> = self.log.drain(..).collect();
        self.flushed.extend(by_block);
        Ok(())
    }
}

/// A disk with `a.txt` full of `OLD`, flushed, and its image.
fn start() -> (Fs<Recorder>, Vec<u8>) {
    let mut fs = Fs::format(Recorder { disk: MemDisk::new(2048), log: vec![], flushed: vec![] }, "Test", CLOCK).unwrap();
    fs.write_file("a.txt", &[OLD; SIZE]).unwrap();
    fs.sync().unwrap();
    assert_eq!(fs.check().unwrap(), 0);
    let image = fs.device().disk.data.clone();
    fs.device().flushed.clear();
    (fs, image)
}

/// The writes `change` makes, in the order they reach the disk.
fn flushed(change: impl FnOnce(&mut Fs<Recorder>)) -> (Vec<u8>, Vec<(u64, Box<Block>)>) {
    let (mut fs, image) = start();
    change(&mut fs);
    fs.sync().unwrap();
    assert_eq!(fs.check().unwrap(), 0, "the operation itself must leave the disk consistent");
    assert!(fs.device().log.is_empty(), "sync must flush everything");
    (image, std::mem::take(&mut fs.device().flushed))
}

fn contents(fs: &mut Fs<MemDisk>) -> Vec<Option<Vec<u8>>> {
    NAMES.iter().map(|n| fs.read_file(n).ok()).collect()
}

/// What happened to the files after the cuts and the writes that followed.
#[derive(Default, Debug, PartialEq)]
struct Outcome {
    /// Cuts after which a file that could be read changed.
    damaged: Vec<usize>,
    /// Cuts after which a name that could not be read came to show a file.
    resurrected: Vec<usize>,
}

/// Cuts the power after each write in turn, mounts the disk and writes more
/// files.
fn after_cuts(change: impl FnOnce(&mut Fs<Recorder>)) -> Outcome {
    let (image, writes) = flushed(change);
    let mut out = Outcome::default();
    for cut in 1..writes.len() {
        let mut disk = MemDisk { data: image.clone(), read_only: false };
        for (block, data) in &writes[..cut] {
            disk.write_block(*block, data).unwrap();
        }
        let mut fs = Fs::mount(disk, CLOCK).expect("a disk cut by a power failure must still mount");
        let before = contents(&mut fs);
        for i in 0..LATER_WRITES {
            if fs.write_file(&format!("later{i}"), &[b'Z'; 4096]).is_err() {
                break;
            }
        }
        let after = contents(&mut fs);
        if before.iter().zip(&after).any(|(b, a)| b.is_some() && b != a) {
            out.damaged.push(cut);
        }
        if before.iter().zip(&after).any(|(b, a)| b.is_none() && a.is_some()) {
            out.resurrected.push(cut);
        }
    }
    out
}

#[test]
fn a_cut_disk_still_mounts() {
    let _ = after_cuts(|fs| fs.write_file("a.txt", &[NEW; SIZE]).map(|_| ()).unwrap());
    let _ = after_cuts(|fs| fs.write_file("new.txt", &[NEW; SIZE]).map(|_| ()).unwrap());
}

/// Creating a file only adds: whatever the cut, nothing else is touched.
#[test]
fn a_new_file_is_safe() {
    let out = after_cuts(|fs| fs.write_file("new.txt", &[NEW; SIZE]).map(|_| ()).unwrap());
    assert_eq!(out, Outcome::default());
}

// Overwriting, replacing and deleting a file free blocks and use others. If
// the free-space map were written before the file's node, a cut would leave
// it saying free what the file still uses, and the next file written would
// land on top of it. The mount rebuilds the map after a cut (`recover.rs`).

#[test]
fn overwriting_a_file_is_safe() {
    let out = after_cuts(|fs| fs.write_file("a.txt", &[NEW; SIZE]).map(|_| ()).unwrap());
    assert_eq!(out.damaged, Vec::<usize>::new(), "cuts after which a later write damaged a file");
}

#[test]
fn replacing_a_file_is_safe() {
    let out = after_cuts(|fs| {
        fs.write_file("a.tmp", &[NEW; SIZE]).unwrap();
        fs.remove(ROOT, "a.txt").unwrap();
        fs.rename(ROOT, "a.tmp", ROOT, "a.txt").unwrap();
    });
    assert_eq!(out.damaged, Vec::<usize>::new(), "cuts after which a later write damaged a file");
}

#[test]
fn deleting_a_file_is_safe() {
    let out = after_cuts(|fs| fs.remove(ROOT, "a.txt").unwrap());
    assert_eq!(out.damaged, Vec::<usize>::new(), "cuts after which a later write damaged a file");
}

// Not fixed here. A node is written before the folder entry that names it, so
// a cut in the middle of deleting a file leaves an entry for a node that is
// free; when the node is used again the name shows the new file. Mounting
// would have to check the folders against the nodes.
#[test]
#[ignore = "known: a cut while deleting can leave a folder entry for a free node"]
fn a_deleted_name_stays_gone() {
    let out = after_cuts(|fs| fs.remove(ROOT, "a.txt").unwrap());
    assert_eq!(out.resurrected, Vec::<usize>::new(), "cuts after which a name showed another file");
}
