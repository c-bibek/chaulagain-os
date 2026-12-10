// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! IP addresses as text and as NetworkManager's numbers.

// libc has no binding of these two; their glibc declarations.
unsafe extern "C" {
    fn inet_pton(family: libc::c_int, source: *const libc::c_char, destination: *mut libc::c_void) -> libc::c_int;
    fn inet_ntop(
        family: libc::c_int,
        source: *const libc::c_void,
        destination: *mut libc::c_char,
        size: libc::socklen_t,
    ) -> *const libc::c_char;
}

/// Four decimal parts only, not the shorter inet_aton() forms; host order.
pub fn parse_ipv4(text: &str) -> Option<u32> {
    let bytes = text.as_bytes();
    let mut result: u32 = 0;
    let mut position = 0;
    for part in 0..4 {
        if part > 0 {
            if bytes.get(position) != Some(&b'.') {
                return None;
            }
            position += 1;
        }
        let mut digits = 0;
        let mut byte: u32 = 0;
        while position < bytes.len() && bytes[position].is_ascii_digit() && digits < 3 {
            byte = byte * 10 + u32::from(bytes[position] - b'0');
            position += 1;
            digits += 1;
        }
        if digits == 0 || byte > 255 {
            return None;
        }
        result = (result << 8) | byte;
    }
    (position == bytes.len()).then_some(result)
}

/// As inet_pton reads it, with a colon at least.
pub fn parse_ipv6(text: &str) -> Option<[u8; 16]> {
    if !text.contains(':') {
        return None;
    }
    let c = std::ffi::CString::new(text).ok()?;
    let mut address = [0u8; 16];
    // SAFETY: the buffer holds the 16 bytes inet_pton writes.
    let parsed = unsafe { inet_pton(libc::AF_INET6, c.as_ptr(), address.as_mut_ptr().cast()) };
    (parsed == 1).then_some(address)
}

pub fn format_ipv4(address: u32) -> String {
    format!("{}.{}.{}.{}", address >> 24, (address >> 16) & 0xff, (address >> 8) & 0xff, address & 0xff)
}

/// INET6_ADDRSTRLEN, checked against the header in a test.
pub(crate) const INET6_ADDRSTRLEN: usize = 46;

/// As inet_ntop writes it.
pub fn format_ipv6(address: &[u8; 16]) -> String {
    let mut text = [0 as libc::c_char; INET6_ADDRSTRLEN];
    // SAFETY: the address is 16 bytes and the buffer INET6_ADDRSTRLEN long.
    let written = unsafe { inet_ntop(libc::AF_INET6, address.as_ptr().cast(), text.as_mut_ptr(), text.len() as u32) };
    if written.is_null() {
        return String::new();
    }
    // SAFETY: inet_ntop wrote a NUL-terminated string into the buffer.
    unsafe { std::ffi::CStr::from_ptr(text.as_ptr()) }.to_string_lossy().into_owned()
}

/// An "ay" of 16 bytes; empty when it is not one.
pub fn format_ipv6_bytes(bytes: &[u8]) -> String {
    match <[u8; 16]>::try_from(bytes) {
        Ok(address) => format_ipv6(&address),
        Err(_) => String::new(),
    }
}

/// 4 or 6, or 0 for text that is no address.
pub fn family(text: &str) -> i32 {
    if parse_ipv4(text).is_some() {
        4
    } else if parse_ipv6(text).is_some() {
        6
    } else {
        0
    }
}

/// The address as it is written canonically, empty for text that is no
/// address.
pub fn normalized(text: &str) -> String {
    if let Some(v4) = parse_ipv4(text) {
        return format_ipv4(v4);
    }
    parse_ipv6(text).map(|v6| format_ipv6(&v6)).unwrap_or_default()
}

pub fn is_link_local(text: &str) -> bool {
    if let Some(v4) = parse_ipv4(text) {
        return v4 & 0xffff0000 == 0xa9fe0000;
    }
    parse_ipv6(text).is_some_and(|v6| v6[0] == 0xfe && v6[1] & 0xc0 == 0x80)
}

