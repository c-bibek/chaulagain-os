// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Passwords and other secrets in memory: overwritten with zeros when they
//! go, so they don't linger in freed memory, and never printed.

use std::fmt;
use std::sync::atomic::{Ordering, compiler_fence};

/// Overwrites the bytes with zeros in a way the compiler keeps.
pub fn wipe(bytes: &mut [u8]) {
    for byte in bytes.iter_mut() {
        // SAFETY: a write through a valid, exclusive reference.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

/// Wipes the string's whole buffer, spare capacity included, and empties it.
pub fn wipe_string(text: &mut String) {
    let mut bytes = std::mem::take(text).into_bytes();
    wipe_vec(&mut bytes);
}

/// Wipes the vector's whole buffer, spare capacity included, and empties it.
pub fn wipe_vec(bytes: &mut Vec<u8>) {
    let capacity = bytes.capacity();
    bytes.clear();
    // SAFETY: the buffer holds `capacity` bytes; u8 has no invalid values
    // and nothing reads them before they are zero.
    unsafe {
        let spare = std::slice::from_raw_parts_mut(bytes.as_mut_ptr(), capacity);
        wipe(spare);
    }
}

/// A secret's bytes: wiped when dropped, and only ever shown as their
/// length. Growing it never leaves a copy behind in freed memory.
#[derive(Default, PartialEq, Eq)]
pub struct Secret {
    bytes: Vec<u8>,
}

impl Secret {
    pub fn new() -> Secret {
        Secret::default()
    }

    /// Takes the bytes of `text`, wiping the string.
    pub fn from_string(text: &mut String) -> Secret {
        let mut secret = Secret::new();
        secret.push(text.as_bytes());
        wipe_string(text);
        secret
    }

    pub fn from_bytes(bytes: &[u8]) -> Secret {
        let mut secret = Secret::new();
        secret.push(bytes);
        secret
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Appends, moving into a larger buffer first when needed and wiping
    /// the old one.
    pub fn push(&mut self, more: &[u8]) {
        let needed = self.bytes.len() + more.len();
        if needed > self.bytes.capacity() {
            let mut larger = Vec::with_capacity(needed.max(32).next_power_of_two());
            larger.extend_from_slice(&self.bytes);
            wipe_vec(&mut self.bytes);
            self.bytes = larger;
        }
        self.bytes.extend_from_slice(more);
    }

    /// Drops the first `count` bytes, wiping what moves out of the way.
    pub fn consume(&mut self, count: usize) {
        let count = count.min(self.bytes.len());
        let length = self.bytes.len();
        self.bytes.copy_within(count.., 0);
        wipe(&mut self.bytes[length - count..]);
        self.bytes.truncate(length - count);
    }

    pub fn clear(&mut self) {
        wipe_vec(&mut self.bytes);
    }
}

impl Clone for Secret {
    fn clone(&self) -> Secret {
        Secret::from_bytes(&self.bytes)
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        wipe_vec(&mut self.bytes);
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Secret({} bytes)", self.bytes.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grows_consumes_and_clears() {
        let mut secret = Secret::new();
        for _ in 0..40 {
            secret.push(b"ab");
        }
        assert_eq!(secret.len(), 80);
        secret.consume(78);
        assert_eq!(secret.as_bytes(), b"ab");
        secret.clear();
        assert!(secret.is_empty());
        assert_eq!(format!("{:?}", Secret::from_bytes(b"hunter2")), "Secret(7 bytes)");
    }

    #[test]
    fn takes_a_string_and_wipes_it() {
        let mut text = String::from("password");
        let secret = Secret::from_string(&mut text);
        assert!(text.is_empty());
        assert_eq!(secret.as_bytes(), b"password");
    }
}
