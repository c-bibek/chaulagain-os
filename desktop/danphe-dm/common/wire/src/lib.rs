// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The display manager's two protocols.
//!
//! The login screen's protocol, on the socket GREETD_SOCK names: each
//! message a JSON object after its length, a native-endian u32. The daemon and its
//! helper exchange one compact JSON object per line. A password passes
//! through both, so every buffer that held a message is wiped.

pub mod json;

pub use danphe_base::secret::{Secret, wipe, wipe_string, wipe_vec};
pub use json::Json;

/// The largest frame the login screen may send.
pub const MAX_FRAME_SIZE: u32 = 64 * 1024;

/// The frame for a message to or from the login screen.
pub fn encode_frame(message: &Json) -> Secret {
    let payload = message.serialize();
    let mut frame = Secret::new();
    frame.push(&(payload.len() as u32).to_ne_bytes());
    frame.push(payload.as_bytes());
    frame
}

/// Takes frames out of the bytes that arrive. An oversized frame, or one
/// that is not a JSON object, fails it for good.
#[derive(Debug, Default)]
pub struct FrameReader {
    buffer: Secret,
    failed: bool,
}

impl FrameReader {
    pub fn new() -> FrameReader {
        FrameReader::default()
    }

    pub fn append(&mut self, bytes: &[u8]) {
        self.buffer.push(bytes);
    }

    pub fn failed(&self) -> bool {
        self.failed
    }

    /// The next whole message, if one has arrived.
    pub fn next(&mut self) -> Option<Json> {
        if self.failed || self.buffer.len() < 4 {
            return None;
        }
        let bytes = self.buffer.as_bytes();
        let length = u32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if length > MAX_FRAME_SIZE {
            self.failed = true;
            return None;
        }
        let end = 4 + length as usize;
        if bytes.len() < end {
            return None;
        }
        let document = Json::parse(&bytes[4..end]);
        // Only the frame taken out: the bytes after it are the next one.
        self.buffer.consume(end);
        match document {
            Some(document) if document.is_object() => Some(document),
            _ => {
                self.failed = true;
                None
            }
        }
    }
}

/// A message to or from the helper, with its line end.
pub fn encode_line(message: &Json) -> Secret {
    let mut line = message.serialize();
    line.push(b"\n");
    line
}

/// The object on a line, white space around it allowed.
pub fn decode_line(line: &[u8]) -> Option<Json> {
    let space = |c: &u8| matches!(c, b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r');
    let start = line.iter().position(|c| !space(c)).unwrap_or(line.len());
    let end = line.iter().rposition(|c| !space(c)).map_or(start, |end| end + 1);
    Json::parse(&line[start..end.max(start)]).filter(Json::is_object)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(payload: &[u8]) -> Vec<u8> {
        let mut bytes = (payload.len() as u32).to_ne_bytes().to_vec();
        bytes.extend_from_slice(payload);
        bytes
    }

    #[test]
    fn frames_survive_splits_and_batches() {
        let first = encode_frame(&Json::object([("type", "success".into())]));
        let second = encode_frame(&Json::object([("type", "cancel_session".into())]));
        assert_eq!(first.as_bytes(), frame(br#"{"type":"success"}"#));
        let mut reader = FrameReader::new();
        reader.append(&first.as_bytes()[..3]);
        assert!(reader.next().is_none());
        reader.append(&first.as_bytes()[3..]);
        reader.append(second.as_bytes());
        let a = reader.next().unwrap();
        let b = reader.next().unwrap();
        assert_eq!(a.get("type").to_text(), "success");
        assert_eq!(b.get("type").to_text(), "cancel_session");
        assert!(reader.next().is_none());
        assert!(!reader.failed());
    }

    #[test]
    fn oversized_or_malformed_frames_fail_the_reader() {
        let mut oversized = FrameReader::new();
        oversized.append(&(MAX_FRAME_SIZE + 1).to_ne_bytes());
        assert!(oversized.next().is_none());
        assert!(oversized.failed());
        // Failed for good, whatever comes after.
        oversized.append(&frame(b"{}"));
        assert!(oversized.next().is_none());

        let mut malformed = FrameReader::new();
        malformed.append(&frame(b"[1,2]"));
        assert!(malformed.next().is_none());
        assert!(malformed.failed());

        let mut exact = FrameReader::new();
        let payload = format!("{{\"a\":\"{}\"}}", "x".repeat(MAX_FRAME_SIZE as usize - 8));
        exact.append(&frame(payload.as_bytes()));
        assert!(exact.next().is_some());
    }

    #[test]
    fn lines_round_trip() {
        let message = Json::object([("type", "answer".into()), ("response", Json::Null)]);
        let line = encode_line(&message);
        assert_eq!(line.as_bytes(), b"{\"type\":\"answer\",\"response\":null}\n");
        assert_eq!(decode_line(line.as_bytes()).unwrap(), message);
        assert_eq!(decode_line(b" \x0b{\"a\":1}\x0c\r\n").unwrap().get("a").to_int(), 1);
        assert!(decode_line(b"not json").is_none());
        assert!(decode_line(b"[1]").is_none());
        assert!(decode_line(b"").is_none());
    }
}
