//! The messages of the rings between the computer and the firmware
//! ("msgbuf"). All little endian.

use crate::{le16, le32, put};

pub const CREATE_CMPLT: u8 = 4;
pub const DELETE_CMPLT: u8 = 6;
pub const IOCTL_CMPLT: u8 = 0xC;
pub const EVENT: u8 = 0xE;
pub const TX_STATUS: u8 = 0x10;
pub const RX_CMPLT: u8 = 0x12;

pub const POST_IOCTL_RESP: u8 = 0xB;
pub const POST_EVENT: u8 = 0xD;

/// The sizes of the messages on the rings we write.
pub const CTRL_ITEM: usize = 40;
pub const RX_ITEM: usize = 32;
pub const TX_ITEM: usize = 48;

/// The request number of every ioctl; its transaction number tells them
/// apart.
const IOCTL_ID: u32 = 0xFFFE;
/// The longest command sent.
pub const MAX_IOCTL: usize = 1518;

fn head<const N: usize>(kind: u8, id: u32) -> [u8; N] {
    let mut m = [0; N];
    m[0] = kind;
    put(&mut m, 4, &id.to_le_bytes());
    m
}

/// Runs firmware command `cmd` on the buffer at `addr`.
pub fn ioctl(cmd: u32, trans: u16, len: usize, addr: u64) -> [u8; CTRL_ITEM] {
    let mut m = head(9, IOCTL_ID);
    put(&mut m, 8, &cmd.to_le_bytes());
    put(&mut m, 12, &trans.to_le_bytes());
    put(&mut m, 14, &(len.min(MAX_IOCTL) as u16).to_le_bytes());
    put(&mut m, 16, &(len as u16).to_le_bytes());
    put(&mut m, 24, &addr.to_le_bytes());
    m
}

/// Gives the firmware a buffer for command replies or events.
pub fn post_control(kind: u8, id: u32, len: usize, addr: u64) -> [u8; CTRL_ITEM] {
    let mut m = head(kind, id);
    put(&mut m, 8, &(len as u16).to_le_bytes());
    put(&mut m, 16, &addr.to_le_bytes());
    m
}

/// Gives the firmware a buffer for a received frame.
pub fn post_rx(id: u32, len: usize, addr: u64) -> [u8; RX_ITEM] {
    let mut m = head(0x11, id);
    put(&mut m, 10, &(len as u16).to_le_bytes());
    put(&mut m, 24, &addr.to_le_bytes());
    m
}

/// Sends an Ethernet frame: its header here, `len` bytes at `addr`.
pub fn post_tx(id: u32, eth: &[u8; 14], prio: u8, len: usize, addr: u64) -> [u8; TX_ITEM] {
    let mut m = head(0xF, id);
    put(&mut m, 8, eth);
    m[22] = 1 | (prio & 7) << 5; // an 802.3 frame
    m[23] = 1; // one segment
    put(&mut m, 32, &addr.to_le_bytes());
    put(&mut m, 42, &(len as u16).to_le_bytes());
    m
}

/// Opens a ring for the frames to `da` of one access category.
pub fn create_flow(ring: u16, da: &[u8; 6], sa: &[u8; 6], tid: u8, items: u16, addr: u64) -> [u8; CTRL_ITEM] {
    let mut m = head(3, 0);
    put(&mut m, 8, da);
    put(&mut m, 14, sa);
    m[20] = tid;
    put(&mut m, 22, &ring.to_le_bytes());
    put(&mut m, 28, &items.to_le_bytes());
    put(&mut m, 30, &(TX_ITEM as u16).to_le_bytes());
    put(&mut m, 32, &addr.to_le_bytes());
    m
}

pub fn delete_flow(ring: u16) -> [u8; CTRL_ITEM] {
    let mut m = head(5, 0);
    put(&mut m, 8, &ring.to_le_bytes());
    m
}

/// The access category of a priority, as the firmware numbers them.
pub fn fifo(prio: u8) -> u8 {
    [0, 1, 1, 0, 2, 2, 3, 3][usize::from(prio & 7)]
}

/// What the firmware tells on its rings.
#[derive(Debug, PartialEq, Eq)]
pub enum Completion {
    /// A command ended: reply buffer, status, transaction, reply length.
    Ioctl { buf: u32, status: i16, trans: u16, len: usize },
    /// An event: buffer, length.
    Event { buf: u32, len: usize },
    FlowOpen { ring: u16, status: i16 },
    FlowClosed { ring: u16 },
    /// Frame `id` of ring `ring` left (or not).
    Sent { id: u32, ring: u16, status: u16 },
    /// A frame received: buffer, where in it, length. Offset 0: the usual
    /// one.
    Received { buf: u32, offset: usize, len: usize },
    /// Nothing to do for it.
    Other(u8),
}

pub fn completion(m: &[u8]) -> Completion {
    let id = le32(m, 4);
    let status = le16(m, 8) as i16;
    let ring = le16(m, 10);
    match m.first().copied().unwrap_or(0) {
        IOCTL_CMPLT => Completion::Ioctl { buf: id, status, trans: le16(m, 14), len: le16(m, 12).into() },
        EVENT => Completion::Event { buf: id, len: le16(m, 12).into() },
        CREATE_CMPLT => Completion::FlowOpen { ring, status },
        DELETE_CMPLT => Completion::FlowClosed { ring },
        TX_STATUS => Completion::Sent { id, ring, status: le16(m, 14) },
        RX_CMPLT => Completion::Received { buf: id, offset: le16(m, 16).into(), len: le16(m, 14).into() },
        k => Completion::Other(k),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts() {
        let m = ioctl(263, 7, 2000, 0x1_2345_6789);
        assert_eq!((m[0], le32(&m, 4), le32(&m, 8), le16(&m, 12)), (9, 0xFFFE, 263, 7));
        assert_eq!((le16(&m, 14), le16(&m, 16), le32(&m, 24), le32(&m, 28)), (1518, 2000, 0x2345_6789, 1));
        let m = post_tx(5, &[9; 14], 6, 100, 0x1000);
        assert_eq!((m[8], m[21], m[22], m[23], le32(&m, 32), le16(&m, 42)), (9, 9, 0xC1, 1, 0x1000, 100));
        let m = create_flow(2, &[1; 6], &[2; 6], 3, 512, 0x2000);
        assert_eq!((m[8], m[14], m[20], le16(&m, 22), le16(&m, 28), le16(&m, 30), le32(&m, 32)), (1, 2, 3, 2, 512, 48, 0x2000));
    }

    #[test]
    fn completions() {
        let mut m = [0u8; 32];
        m[0] = IOCTL_CMPLT;
        m[4] = 3;
        put(&mut m, 8, &(-23i16).to_le_bytes());
        m[12] = 4;
        m[14] = 9;
        assert_eq!(completion(&m), Completion::Ioctl { buf: 3, status: -23, trans: 9, len: 4 });
        assert_eq!(completion(&[]), Completion::Other(0));
    }
}
