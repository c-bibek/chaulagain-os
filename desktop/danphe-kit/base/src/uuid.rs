// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Universally unique identifiers: random ones (version 4) for names that
//! must not collide, and the 36-character text form.

use std::fmt;

/// Sixteen bytes; the default is the nil UUID.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Uuid {
    bytes: [u8; 16],
}

impl Uuid {
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self { bytes }
    }

    /// Version 4, from the kernel's random source.
    pub fn generate() -> Self {
        let mut bytes = [0u8; 16];
        fill_random(&mut bytes);
        bytes[6] = (bytes[6] & 0x0F) | 0x40;
        bytes[8] = (bytes[8] & 0x3F) | 0x80;
        Self { bytes }
    }

    /// 36 characters with hyphens, with or without braces, either case.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.as_bytes();
        let text = match text {
            [b'{', inner @ .., b'}'] if text.len() == 38 => inner,
            _ => text,
        };
        if text.len() != 36 {
            return None;
        }
        let mut bytes = [0u8; 16];
        let mut digits = text.iter().enumerate().filter_map(|(i, &c)| match i {
            8 | 13 | 18 | 23 => (c != b'-').then_some(None),
            _ => Some((c as char).to_digit(16)),
        });
        for byte in &mut bytes {
            let high = digits.next()??;
            let low = digits.next()??;
            *byte = (high << 4 | low) as u8;
        }
        // A hyphen out of place shows up as a missing digit.
        digits.next().is_none().then_some(Self { bytes })
    }

    pub fn is_nil(&self) -> bool {
        self.bytes.iter().all(|&b| b == 0)
    }

    pub fn version(&self) -> u8 {
        self.bytes[6] >> 4
    }

    pub fn bytes(&self) -> &[u8; 16] {
        &self.bytes
    }

    /// The 32 hexadecimal digits alone, as a name for a file.
    pub fn simple(&self) -> String {
        self.bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// Lower case, hyphens, no braces: "xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx".
impl fmt::Display for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, byte) in self.bytes.iter().enumerate() {
            if matches!(i, 4 | 6 | 8 | 10) {
                f.write_str("-")?;
            }
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

fn fill_random(buffer: &mut [u8]) {
    let mut filled = 0;
    while filled < buffer.len() {
        let rest = &mut buffer[filled..];
        // SAFETY: the kernel writes at most `rest.len()` bytes into `rest`,
        // which is valid for writes of that many.
        let n = unsafe { libc::getrandom(rest.as_mut_ptr().cast(), rest.len(), 0) };
        if n > 0 {
            filled += n as usize;
        } else if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            // Without randomness no name made from it can be trusted.
            std::process::abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn generates_parses_and_formats() {
        let mut seen = HashSet::new();
        for _ in 0..100 {
            let uuid = Uuid::generate();
            assert_eq!(uuid.version(), 4);
            assert_eq!(uuid.bytes()[8] & 0xC0, 0x80);
            let text = uuid.to_string();
            assert_eq!(text.len(), 36);
            assert_eq!(text.as_bytes()[14], b'4');
            assert_eq!(Uuid::parse(&text), Some(uuid));
            assert_eq!(uuid.simple(), text.replace('-', ""));
            seen.insert(text);
        }
        assert_eq!(seen.len(), 100);

        let parsed = Uuid::parse("{123E4567-E89B-12D3-A456-426614174000}").unwrap();
        assert_eq!(parsed.to_string(), "123e4567-e89b-12d3-a456-426614174000");
        assert_eq!(Uuid::parse("123e4567e89b12d3a456426614174000"), None);
        assert_eq!(Uuid::parse("123e4567-e89b-12d3-a456-42661417400g"), None);
        assert_eq!(Uuid::parse("123e4567-e89b-12d3-a456-4266141740-0"), None);
        assert!(Uuid::default().is_nil());
        assert_eq!(Uuid::default().to_string(), "00000000-0000-0000-0000-000000000000");
    }
}
