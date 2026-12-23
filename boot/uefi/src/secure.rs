//! Secure Boot: the firmware (through shim) checked this loader's
//! signature; the loader checks the kernel and the boot pack it starts.
//!
//! The key that signs them (Ed25519) is built into the loader
//! (`JUSTOS_KERNEL_KEY` at build time, see `build.rs`), so it is as trusted
//! as the loader itself. A slot carries its signature in its header; a live
//! medium in `\JUSTOS\LIVE.SIG`:
//!
//! ```text
//! slot header (tools/justtool/src/slot.rs)
//!   0x30 SHA-256 of the sectors after the header (kernel and boot pack)
//!   0x80 Ed25519 signature of bytes 0x00..0x80
//! LIVE.SIG (one sector)
//!   0x00 "JUSTSIG1"   0x08 entry   0x10 kernel memory size   0x18 kernel bytes
//!   0x20 SHA-256 of the kernel   0x40 of the boot pack   0x60 of the system volume
//!   0x80 Ed25519 signature of bytes 0x00..0x80
//! ```
//!
//! With Secure Boot off nothing is checked: the firmware would start any
//! loader anyway.

use crate::efi::{Guid, Status, SUCCESS};
use justtls::ed25519;
use justtls::sha2::Sha256;

include!(concat!(env!("OUT_DIR"), "/kernel_key.rs"));

const GLOBAL_VARIABLE: Guid = Guid(0x8BE4DF61, 0x93CA, 0x11D2, [0xAA, 0x0D, 0x00, 0xE0, 0x98, 0x03, 0x2B, 0x8C]);
pub const LIVE_MAGIC: &[u8; 8] = b"JUSTSIG1";
pub const SIGNED_PART: usize = 0x80;

type GetVariable = unsafe extern "efiapi" fn(*const u16, *const Guid, *mut u32, *mut usize, *mut u8) -> Status;

/// Whether the firmware enforces Secure Boot (the `SecureBoot` variable).
pub fn enabled(runtime_services: *const u8) -> bool {
    if runtime_services.is_null() {
        return false;
    }
    let name = crate::ucs2::<16>("SecureBoot");
    let (mut attrs, mut size, mut value) = (0u32, 1usize, 0u8);
    // SAFETY: GetVariable is the seventh service after the 24-byte header
    // of EFI_RUNTIME_SERVICES; the buffers outlive the call.
    unsafe {
        let get = *(runtime_services.add(24 + 6 * 8) as *const GetVariable);
        get(name.as_ptr(), &GLOBAL_VARIABLE, &mut attrs, &mut size, &mut value) == SUCCESS && size == 1 && value == 1
    }
}

/// The signature of a header-like sector, by the key in this loader.
pub fn signed(sector: &[u8]) -> bool {
    match KERNEL_KEY {
        Some(key) => {
            sector.len() >= SIGNED_PART + 64 && ed25519::verify(&key, &sector[..SIGNED_PART], &sector[SIGNED_PART..SIGNED_PART + 64])
        }
        None => false,
    }
}

pub fn has_key() -> bool {
    KERNEL_KEY.is_some()
}

/// SHA-256 of memory pieces, one after the other.
pub fn digest(parts: &[(u64, u64)]) -> [u8; 32] {
    let mut h = Sha256::new();
    for &(addr, len) in parts {
        if len == 0 {
            continue;
        }
        // SAFETY: the caller loaded `len` bytes (and zero padding) there.
        h.update(unsafe { core::slice::from_raw_parts(addr as *const u8, len as usize) });
    }
    h.finish()
}
