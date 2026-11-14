//! Short-lived, non-formatting storage for authentication input.
//!
//! Callers must never clone, log, serialize, snapshot, or retain this value.

use std::{
    io::{self, Read},
    ptr::NonNull,
    slice,
};
use zeroize::Zeroize;

const MAX_SECRET_BYTES: usize = 4096;

/// A bounded anonymous mapping for transient authentication input.
///
/// Debug is intentionally not implemented. The full mapping is wiped before
/// it is unmapped; construction fails closed if `mlock` or `MADV_DONTDUMP`
/// cannot be applied.
pub struct SecretBuffer {
    ptr: NonNull<u8>,
    capacity: usize,
    len: usize,
    mapped: usize,
}

// Exclusive ownership may move to an IPC worker. No aliases or shared access
// are created; the mapping remains protected until Drop on its owning thread.
unsafe impl Send for SecretBuffer {}

impl SecretBuffer {
    pub fn new(capacity: usize) -> io::Result<Self> {
        if capacity == 0 || capacity > MAX_SECRET_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "secret capacity outside 1..=4096",
            ));
        }
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        if page <= 0 {
            return Err(io::Error::last_os_error());
        }
        let page = page as usize;
        let mapped = capacity
            .checked_add(page - 1)
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?
            / page
            * page;
        let raw = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                mapped,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if raw == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let Some(ptr) = NonNull::new(raw.cast::<u8>()) else {
            unsafe {
                libc::munmap(raw, mapped);
            }
            return Err(io::Error::other("mmap returned null"));
        };
        if unsafe { libc::mlock(raw, mapped) } != 0 {
            let error = io::Error::last_os_error();
            unsafe {
                wipe(ptr.as_ptr(), mapped);
                libc::munmap(raw, mapped);
            }
            return Err(error);
        }
        if unsafe { libc::madvise(raw, mapped, libc::MADV_DONTDUMP) } != 0 {
            let error = io::Error::last_os_error();
            unsafe {
                wipe(ptr.as_ptr(), mapped);
                libc::munlock(raw, mapped);
                libc::munmap(raw, mapped);
            }
            return Err(error);
        }
        Ok(Self {
            ptr,
            capacity,
            len: 0,
            mapped,
        })
    }

    #[cfg(test)]
    pub fn push_utf8(&mut self, text: &str) -> bool {
        let bytes = text.as_bytes();
        if self.len.saturating_add(bytes.len()) > self.capacity {
            return false;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                self.ptr.as_ptr().add(self.len),
                bytes.len(),
            );
        }
        self.len += bytes.len();
        true
    }

    /// Encode one Unicode scalar directly into protected storage. Call this
    /// with key-event text before constructing any ordinary String.
    pub fn push_codepoint(&mut self, value: u32) -> bool {
        let Some(ch) = char::from_u32(value) else {
            return false;
        };
        let mut encoded = [0u8; 4];
        let bytes = ch.encode_utf8(&mut encoded).as_bytes();
        if self.len.saturating_add(bytes.len()) > self.capacity {
            encoded.zeroize();
            return false;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                self.ptr.as_ptr().add(self.len),
                bytes.len(),
            );
        }
        self.len += bytes.len();
        encoded.zeroize();
        true
    }

    /// Read exactly `len` bytes directly into protected storage.
    pub fn read_exact_from<R: Read>(&mut self, reader: &mut R, len: usize) -> io::Result<()> {
        self.clear();
        if len > self.capacity {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "secret exceeds capacity",
            ));
        }
        let target = unsafe { slice::from_raw_parts_mut(self.ptr.as_ptr(), len) };
        if let Err(error) = reader.read_exact(target) {
            self.clear();
            return Err(error);
        }
        self.len = len;
        Ok(())
    }

    /// Removes one complete UTF-8 scalar from the tail.
    pub fn backspace(&mut self) {
        if self.len == 0 {
            return;
        }
        let bytes = self.as_bytes();
        let mut start = self.len - 1;
        while start > 0 && bytes[start] & 0b1100_0000 == 0b1000_0000 {
            start -= 1;
        }
        unsafe {
            wipe(self.ptr.as_ptr().add(start), self.len - start);
        }
        self.len = start;
    }

    pub fn clear(&mut self) {
        unsafe {
            wipe(self.ptr.as_ptr(), self.mapped);
        }
        self.len = 0;
    }

    pub fn as_bytes(&self) -> &[u8] {
        unsafe { slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }

    /// Typed characters (UTF-8 scalars), the only figure the UI may show.
    pub fn char_count(&self) -> usize {
        self.as_bytes()
            .iter()
            .filter(|b| **b & 0xc0 != 0x80)
            .count()
    }
}

impl Drop for SecretBuffer {
    fn drop(&mut self) {
        unsafe {
            wipe(self.ptr.as_ptr(), self.mapped);
            libc::munlock(self.ptr.as_ptr().cast(), self.mapped);
            libc::munmap(self.ptr.as_ptr().cast(), self.mapped);
        }
    }
}

unsafe fn wipe(ptr: *mut u8, len: usize) {
    // volatile stores prevent the compiler from eliding the erase.
    for i in 0..len {
        unsafe { std::ptr::write_volatile(ptr.add(i), 0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn utf8_backspace_and_clear_are_bounded() {
        let mut secret = SecretBuffer::new(16).unwrap();
        assert!(secret.push_utf8("aø"));
        secret.backspace();
        assert_eq!(secret.as_bytes(), b"a");
        assert!(!secret.push_utf8("01234567890123456"));
        secret.clear();
        assert!(secret.as_bytes().is_empty());
    }

    #[test]
    fn read_fills_protected_mapping_and_rejects_oversize() {
        let mut secret = SecretBuffer::new(8).unwrap();
        secret.read_exact_from(&mut &b"pw"[..], 2).unwrap();
        assert_eq!(secret.as_bytes(), b"pw");
        assert!(secret.read_exact_from(&mut &b"long"[..], 9).is_err());
        assert!(secret.as_bytes().is_empty());
    }
}
