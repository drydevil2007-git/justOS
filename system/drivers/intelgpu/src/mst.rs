//! DisplayPort multi-stream: several monitors behind one plug, through a hub
//! or from monitor to monitor. This is the part that is the same for every
//! graphics chip: the messages to the hub, over the AUX channel. The chip's
//! part, how it puts several pictures on one link, is in each driver.
//!
//! The names and the numbers are those of DisplayPort 1.2, as Linux's
//! drm_dp_mst_topology.c (MIT) uses them.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// The AUX channel to the hub. Never more than 16 bytes at a time.
pub trait Dpcd {
    fn read(&self, addr: u32, out: &mut [u8]) -> bool;
    fn write(&self, addr: u32, data: &[u8]) -> bool;
    fn us(&self, n: u32);
}

const MSTM_CAP: u32 = 0x21;
const GUID: u32 = 0x30;
const MSTM_CTRL: u32 = 0x111;
const PAYLOAD_SET: u32 = 0x1C0;
const PAYLOAD_STATUS: u32 = 0x2C0;
const DOWN_REQ: u32 = 0x1000;
const UP_REP: u32 = 0x1200;
const DOWN_REP: u32 = 0x1400;
const UP_REQ: u32 = 0x1600;
/// What waits to be read; the lanes' state is 9 bytes further on.
const EVENTS: u32 = 0x2003;
const REPLY_READY: u8 = 1 << 4;
const REQUEST_READY: u8 = 1 << 5;

const LINK_ADDRESS: u8 = 0x01;
const ENUM_PATH_RESOURCES: u8 = 0x10;
const ALLOCATE_PAYLOAD: u8 = 0x11;
const CLEAR_PAYLOAD_ID_TABLE: u8 = 0x14;
const REMOTE_I2C_READ: u8 = 0x22;
const POWER_UP_PHY: u8 = 0x24;
const POWER_DOWN_PHY: u8 = 0x25;
const DEFER: u8 = 5;

/// The time slots the streams share; the first of the 64 is the header's.
pub const SLOTS: u32 = 63;

/// The way to a hub: how many links away, and the port to take at each
/// one, four bits each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Path {
    links: u8,
    ports: [u8; 8],
}

impl Path {
    const FIRST: Path = Path { links: 1, ports: [0; 8] };

    /// The hub on `port` of this one.
    fn next(mut self, port: u8) -> Path {
        let i = self.links as usize - 1;
        self.ports[i / 2] |= port << if i % 2 == 0 { 4 } else { 0 };
        self.links += 1;
        self
    }
}

/// A monitor behind the plug: the last hub and its port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    hub: Path,
    port: u8,
    /// The most the way there carries, 0 if not told.
    pub pbn: u32,
    /// Sound streams it takes.
    sounds: u8,
}

impl Place {
    /// Whatever the way carries.
    pub fn same(&self, other: &Place) -> bool {
        (self.hub, self.port) == (other.hub, other.port)
    }

    /// The ports to take, from the plug on.
    pub fn name(&self) -> String {
        let mut s = String::new();
        for i in 0..self.hub.links as usize - 1 {
            s += &format!("{}.", self.hub.ports[i / 2] >> (4 - i % 2 * 4) & 15);
        }
        s + &format!("{}", self.port)
    }
}

fn crc4(data: &[u8], nibbles: usize) -> u8 {
    (0..nibbles).fold(0, |r, i| (0..4).fold(r ^ data[i / 2] >> (4 - i % 2 * 4) & 15, |r, _| (r << 1) ^ if r & 8 != 0 { 0x13 } else { 0 }))
}

fn crc8(data: &[u8]) -> u8 {
    data.iter().fold(0, |r, b| (0..8).fold(r ^ b, |r, _| (r << 1) ^ if r & 0x80 != 0 { 0xD5 } else { 0 }))
}

/// A message in one piece: nothing the driver says needs more.
fn pack(path: &Path, broadcast: bool, along: bool, body: &[u8]) -> Vec<u8> {
    // A broadcast goes from the first hub to all the others.
    let (path, left) = if broadcast { (&Path::FIRST, 6) } else { (path, path.links - 1) };
    let mut m = Vec::with_capacity(48);
    m.push(path.links << 4 | left);
    m.extend_from_slice(&path.ports[..path.links as usize / 2]);
    m.push((broadcast as u8) << 7 | (along as u8) << 6 | (body.len() as u8 + 1));
    // The first piece and the last.
    m.push(1 << 7 | 1 << 6);
    let n = m.len();
    m[n - 1] |= crc4(&m, n * 2 - 1);
    m.extend_from_slice(body);
    m.push(crc8(body));
    m
}

/// A piece's header: its length, its body's, first, last.
fn header(b: &[u8]) -> Option<(usize, usize, bool, bool)> {
    let n = 3 + (*b.first()? >> 4) as usize / 2;
    let body = (*b.get(n - 2)? & 0x3F) as usize;
    let ok = b[0] != 0 && n <= b.len() && body > 0 && crc4(b, n * 2 - 1) == b[n - 1] & 15;
    ok.then(|| (n, body, b[n - 1] & 1 << 7 != 0, b[n - 1] & 1 << 6 != 0))
}

fn send(d: &impl Dpcd, base: u32, m: &[u8]) -> bool {
    m.chunks(16).enumerate().all(|(i, c)| d.write(base + i as u32 * 16, c))
}

/// Waits for a whole message.
fn receive(d: &impl Dpcd, base: u32, ready: u8, mut ms: u32) -> Option<Vec<u8>> {
    let mut whole = Vec::new();
    let mut begun = false;
    loop {
        let mut e = [0];
        if !d.read(EVENTS, &mut e) {
            return None;
        }
        if e[0] & ready == 0 {
            ms = ms.checked_sub(1)?;
            d.us(1000);
            continue;
        }
        let mut b = [0; 80];
        if !d.read(base, &mut b[..16]) {
            return None;
        }
        let head = header(&b[..16]);
        if let Some((n, body, ..)) = head {
            let mut at = 16;
            while at < n + body {
                if !d.read(base + at as u32, &mut b[at..at + 16]) {
                    return None;
                }
                at += 16;
            }
        }
        // Read: the hub can put the next piece there.
        if !d.write(EVENTS, &[ready]) {
            return None;
        }
        let (n, body, first, last) = head?;
        let body = &b[n..n + body];
        let (body, sum) = body.split_at(body.len() - 1);
        if crc8(body) != sum[0] {
            return None;
        }
        if first {
            whole.clear();
            begun = true;
        }
        if !begun || whole.len() > 512 {
            return None;
        }
        whole.extend_from_slice(body);
        if last {
            return Some(whole);
        }
    }
}

/// Asks the hub at `path`: the answer after its first byte.
fn ask(d: &impl Dpcd, path: &Path, along: bool, body: &[u8]) -> Option<Vec<u8>> {
    let what = body[0];
    for _ in 0..4 {
        if !send(d, DOWN_REQ, &pack(path, what == CLEAR_PAYLOAD_ID_TABLE, along, body)) {
            return None;
        }
        loop {
            // Hubs can take seconds.
            let mut r = receive(d, DOWN_REP, REPLY_READY, 3000)?;
            if r.is_empty() || r[0] & 0x7F != what {
                // An answer to an older question.
                continue;
            }
            if r.remove(0) & 0x80 == 0 {
                return Some(r);
            }
            // No: after the hub's name, why.
            if r.get(16) != Some(&DEFER) {
                return None;
            }
            break;
        }
        d.us(20_000);
    }
    None
}

/// The device on the plug can take several streams.
pub fn capable(d: &impl Dpcd, revision: u8) -> bool {
    let mut b = [0];
    revision >= 0x12 && d.read(MSTM_CAP, &mut b) && b[0] & 1 != 0
}

/// Puts the hub in multi-stream mode. A picture it was showing is lost.
pub fn start(d: &impl Dpcd) -> bool {
    // Awake; streams on, with word of what comes and goes, from the source.
    if !d.write(0x600, &[1]) || !d.write(MSTM_CTRL, &[7]) {
        return false;
    }
    let mut name = [0; 16];
    if d.read(GUID, &mut name) && name == [0; 16] {
        // The source names the hubs that have no name.
        d.write(GUID, b"justOS first hub");
    }
    // A message left from before.
    d.write(EVENTS, &[REPLY_READY | REQUEST_READY]);
    // No streams, here and further on.
    payload(d, 0, 0, SLOTS) && ask(d, &Path::FIRST, true, &[CLEAR_PAYLOAD_ID_TABLE]).is_some()
}

/// Back to one stream.
pub fn stop(d: &impl Dpcd) {
    d.write(MSTM_CTRL, &[0]);
}

/// Every monitor behind the plug. None: the hub does not answer.
pub fn survey(d: &impl Dpcd) -> Option<Vec<Place>> {
    let mut found = Vec::new();
    let mut hubs = Vec::from([Path::FIRST]);
    let mut i = 0;
    while i < hubs.len() && i < 16 {
        let hub = hubs[i];
        i += 1;
        let Some(r) = ask(d, &hub, false, &[LINK_ADDRESS]) else {
            if i == 1 {
                return None;
            }
            continue;
        };
        // The hub's name, how many ports, then the ports.
        let mut rest = r.get(17..).unwrap_or(&[]);
        for _ in 0..r.get(16).map_or(0, |n| n & 15) {
            let &[kind, state, ..] = rest else { break };
            let input = kind & 0x80 != 0;
            let size = if input { 2 } else { 20 };
            if rest.len() < size {
                break;
            }
            let port = kind & 15;
            let sounds = if input { 0 } else { rest[19] & 15 };
            rest = &rest[size..];
            // Speaks these messages; something there; and, behind an
            // adapter, a monitor.
            let (speaks, there, plugged) = (state & 0x80 != 0, state & 0x40 != 0, state & 0x20 != 0);
            if input || !there {
                continue;
            }
            match kind >> 4 & 7 {
                2 if speaks => {
                    if hub.links < 8 {
                        hubs.push(hub.next(port));
                    }
                }
                2 | 3 => found.push(Place { hub, port, pbn: 0, sounds }),
                4 if plugged => found.push(Place { hub, port, pbn: 0, sounds }),
                _ => {}
            }
        }
    }
    for p in &mut found {
        if let Some(&[_, hi, lo, ..]) = ask(d, &p.hub, true, &[ENUM_PATH_RESOURCES, p.port << 4]).as_deref() {
            p.pbn = u32::from_be_bytes([0, 0, hi, lo]);
        }
    }
    Some(found)
}

/// A block of the monitor's description.
pub fn edid(d: &impl Dpcd, at: &Place, block: usize) -> Option<[u8; 128]> {
    // One write, the offset, with no stop after it; then the read.
    let r = ask(d, &at.hub, false, &[REMOTE_I2C_READ, at.port << 4 | 1, 0x50, 1, block as u8 * 128, 1 << 4, 0x50, 128])?;
    r.get(2..130)?.try_into().ok()
}

/// Wakes the way to a monitor, or lets it sleep.
pub fn power(d: &impl Dpcd, at: &Place, on: bool) -> bool {
    ask(d, &at.hub, true, &[if on { POWER_UP_PHY } else { POWER_DOWN_PHY }, at.port << 4]).is_some()
}

/// Asks the hubs on the way for room for stream `id`; 0 gives it back.
pub fn allocate(d: &impl Dpcd, at: &Place, id: u8, pbn: u32) -> bool {
    let mut m = Vec::from([ALLOCATE_PAYLOAD, at.port << 4 | at.sounds, id, (pbn >> 8) as u8, pbn as u8]);
    for i in (0..at.sounds).step_by(2) {
        m.push(i << 4 | if i + 1 < at.sounds { i + 1 } else { 0 });
    }
    ask(d, &at.hub, true, &m).is_some()
}

/// Tells the first hub which slots stream `id` has: none takes it off, and
/// the ones after it move up.
pub fn payload(d: &impl Dpcd, id: u8, start: u32, count: u32) -> bool {
    if !d.write(PAYLOAD_STATUS, &[1]) || !d.write(PAYLOAD_SET, &[id, start as u8, count as u8]) {
        return false;
    }
    status(d, 1, 400)
}

/// The hub saw the link change over to the new slots.
pub fn changed_over(d: &impl Dpcd) -> bool {
    status(d, 2, 3000)
}

fn status(d: &impl Dpcd, bit: u8, ms: u32) -> bool {
    let mut b = [0];
    for _ in 0..ms / 2 {
        if !d.read(PAYLOAD_STATUS, &mut b) {
            return false;
        }
        if b[0] & bit != 0 {
            return true;
        }
        d.us(2000);
    }
    false
}

/// Something behind the hub came or went. Call it now and then.
pub fn events(d: &impl Dpcd) -> bool {
    let mut any = false;
    for _ in 0..16 {
        let mut e = [0];
        if !d.read(EVENTS, &mut e) || e[0] & REQUEST_READY == 0 {
            break;
        }
        let Some(m) = receive(d, UP_REQ, REQUEST_READY, 100) else { break };
        any = true;
        if let Some(&what) = m.first() {
            // Yes, understood.
            send(d, UP_REP, &pack(&Path::FIRST, true, false, &[what & 0x7F]));
        }
    }
    any
}

/// The lanes' state as DPCD 0x202-0x204 has it, from where a hub in
/// multi-stream mode keeps it.
pub fn lanes(d: &impl Dpcd) -> Option<[u8; 6]> {
    let mut s = [0; 6];
    d.read(0x200C, &mut s[..3]).then_some(s)
}

/// The room a picture takes, in 54/64 of a megabyte a second: 24 bits a
/// pixel, and 0.6% for clocks that are not quite alike.
pub fn pbn(clock_khz: u32) -> u32 {
    (clock_khz as u64 * 24 * 64 * 1006).div_ceil(8 * 54 * 1_000_000) as u32
}

/// The same in time slots of a link.
pub fn slots(pbn: u32, rate: u32, lanes: u32) -> u32 {
    pbn.div_ceil((rate / 54_000 * lanes).max(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mst_fake::Hub;
    use alloc::rc::Rc;

    #[test]
    fn sums() {
        // The examples in Linux's own tests.
        assert_eq!((pbn(297_000), pbn(332_880)), (1063, 1191));
        assert_eq!((slots(1063, 540_000, 4), slots(1063, 270_000, 4), slots(40, 540_000, 4), slots(41, 540_000, 4)), (27, 54, 1, 2));
        // The usual check of this CRC (DVB-S2's); the fake hub, which
        // divides at length, checks the other.
        assert_eq!(crc8(b"123456789"), 0xBC);
    }

    #[test]
    fn a_tree_of_hubs() {
        // Two on the first hub, a chain of two more on its port 3, an
        // adapter with nothing on it, an empty port.
        let h = Rc::new(Hub::new());
        h.plug(&[1], Hub::monitor(0x11));
        h.plug(&[2], Hub::monitor(0x22));
        h.plug(&[3], Hub::hub());
        h.plug(&[3, 1], Hub::monitor(0x31));
        h.plug(&[3, 9], Hub::hub());
        h.plug(&[3, 9, 2], Hub::monitor(0x92));
        h.plug(&[4], Hub::adapter(None));
        h.plug(&[5], Hub::adapter(Some(0x55)));
        assert!(capable(&h, 0x12) && !capable(&h, 0x11));
        assert!(start(&h));
        let mut all = survey(&h).unwrap();
        assert!(all.iter().all(|p| p.pbn == 2560));
        let seen: Vec<u8> = all.iter().map(|p| edid(&h, p, 0).unwrap()[17]).collect();
        assert_eq!(seen, [0x11, 0x22, 0x55, 0x31, 0x92]);
        assert_eq!(all[4].name(), "3.9.2");
        assert_eq!(edid(&h, &all[4], 1).unwrap()[17], 0x93);
        let far = all.pop().unwrap();
        assert!(power(&h, &far, true) && payload(&h, 1, 1, 20) && allocate(&h, &far, 1, 700));
        assert_eq!(h.room(&[3, 9, 2]), Some((1, 700)));
        // Not before the link changes over.
        assert!(!changed_over(&h));
        h.change_over(&[20]);
        assert!(changed_over(&h));
        assert!(allocate(&h, &far, 1, 0) && payload(&h, 1, 1, 0) && power(&h, &far, false));
        h.clean();
    }

    #[test]
    fn comings_and_goings() {
        let h = Rc::new(Hub::new());
        assert!(start(&h) && survey(&h) == Some(Vec::new()) && !events(&h));
        h.plug(&[1], Hub::monitor(1));
        h.plug(&[2], Hub::monitor(2));
        assert!(events(&h) && !events(&h));
        assert_eq!(survey(&h).unwrap().len(), 2);
        h.unplug(&[1]);
        // A question while word of a change waits.
        assert_eq!(survey(&h).unwrap().len(), 1);
        assert!(events(&h) && !events(&h));
        h.clean();
        // Out of the socket: no waiting.
        h.gone(true);
        let before = h.slept();
        assert!(survey(&h).is_none() && !events(&h) && !start(&h) && !changed_over(&h));
        assert_eq!(h.slept(), before);
    }

    #[test]
    fn a_hub_that_does_its_worst() {
        let h = Rc::new(Hub::new());
        h.plug(&[1], Hub::monitor(1));
        assert!(start(&h));
        // Not now, twice; then an answer to something else first.
        h.busy(2);
        assert_eq!(survey(&h).unwrap().len(), 1);
        h.stale();
        assert_eq!(survey(&h).unwrap().len(), 1);
        h.garbled();
        assert!(survey(&h).is_none());
        // Silent: it gives up after three seconds.
        h.mute();
        let before = h.slept();
        assert!(survey(&h).is_none());
        assert!((2_900_000..3_500_000).contains(&(h.slept() - before)));
    }
}
