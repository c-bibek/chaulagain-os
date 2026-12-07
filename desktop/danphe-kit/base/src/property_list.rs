// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Property lists: the XML and binary ("bplist00") files application
//! bundles describe themselves in, read as far as bundles need them.
//! Text that is not UTF-8 has its bad bytes replaced by U+FFFD.

const MAXIMUM_DEPTH: usize = 64;
const MAXIMUM_VALUES: usize = 1 << 20;

/// What a value is: every type but these stands in as Other.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Other,
    String,
    Boolean,
    Array,
    Dictionary,
}

/// One value of a list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Value {
    pub kind: Kind,
    pub text: String,
    pub boolean: bool,
    pub array: Vec<Value>,
    pub members: Vec<(String, Value)>,
}

impl Value {
    /// The first member under `key`; nothing when there is none or this is
    /// no dictionary.
    pub fn find(&self, key: &str) -> Option<&Value> {
        self.members.iter().find(|(name, _)| name == key).map(|(_, member)| member)
    }

    /// The member's string; empty when it has none.
    pub fn string(&self, key: &str) -> String {
        match self.find(key) {
            Some(member) if member.kind == Kind::String => member.text.clone(),
            _ => String::new(),
        }
    }

    /// Whether the member is true; bundle keys may also be the string YES
    /// or 1.
    pub fn flag(&self, key: &str) -> bool {
        match self.find(key) {
            Some(member) if member.kind == Kind::Boolean => member.boolean,
            Some(member) => member.kind == Kind::String && (member.text == "YES" || member.text == "1"),
            None => false,
        }
    }

    /// The string, or the strings of an array: bundle keys take either.
    pub fn strings(&self) -> Vec<String> {
        if self.kind == Kind::String {
            return vec![self.text.clone()];
        }
        self.array.iter().filter(|element| element.kind == Kind::String).map(|element| element.text.clone()).collect()
    }
}

/// The whole list. Nothing when the data is neither form, or nests deeper
/// than 64 levels or holds over a million values, as a binary list whose
/// objects refer back to themselves would; a binary object that cannot be
/// read is Other.
pub fn read(data: &[u8]) -> Option<Value> {
    if data.starts_with(b"bplist00") { BinaryReader::new(data).read() } else { read_xml(data) }
}

fn append_utf8(out: &mut Vec<u8>, code: u32) {
    match char::from_u32(code) {
        Some(c) => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        None => out.extend_from_slice("\u{fffd}".as_bytes()),
    }
}

fn text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
}

fn find(data: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from > data.len() {
        return None;
    }
    data[from..].windows(needle.len()).position(|window| window == needle).map(|at| at + from)
}

// strtoul(3) over the whole text: leading white space, a sign and, in base
// 16, a 0x may come first; nothing for text it does not read to the end.
fn whole_number(text: &[u8], radix: u32) -> Option<u64> {
    let mut at = 0;
    while at < text.len() && matches!(text[at], b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r') {
        at += 1;
    }
    let negative = at < text.len() && text[at] == b'-';
    if at < text.len() && (text[at] == b'+' || text[at] == b'-') {
        at += 1;
    }
    if radix == 16
        && text.len() > at + 2
        && text[at] == b'0'
        && (text[at + 1] | 0x20) == b'x'
        && (text[at + 2] as char).is_digit(16)
    {
        at += 2;
    }
    let digits = &text[at..];
    if digits.is_empty() || !digits.iter().all(|&c| (c as char).is_digit(radix)) {
        return None;
    }
    let value = digits.iter().try_fold(0u64, |value, &c| {
        value.checked_mul(u64::from(radix))?.checked_add(u64::from((c as char).to_digit(radix)?))
    })?;
    Some(if negative { value.wrapping_neg() } else { value })
}

struct Tag {
    name: Vec<u8>,
    closing: bool,
    empty: bool,
}

struct XmlReader<'a> {
    text: &'a [u8],
    position: usize,
}

impl XmlReader<'_> {
    fn rest(&self) -> &[u8] {
        &self.text[self.position.min(self.text.len())..]
    }

    // The next element tag, past text, comments, declarations and
    // processing instructions; nothing at the end or on malformed markup.
    fn next_tag(&mut self) -> Option<Tag> {
        loop {
            let open = find(self.text, b"<", self.position)?;
            self.position = open;
            if self.skipped(b"<!--", b"-->") || self.skipped(b"<?", b"?>") || self.skipped(b"<![CDATA[", b"]]>") {
                continue;
            }
            if self.rest().starts_with(b"<!") {
                if !self.skip_declaration() {
                    return None;
                }
                continue;
            }
            let close = find(self.text, b">", self.position)?;
            let mut inside = &self.text[self.position + 1..close];
            self.position = close + 1;

            let closing = inside.starts_with(b"/");
            if closing {
                inside = &inside[1..];
            }
            let empty = inside.ends_with(b"/");
            if empty {
                inside = &inside[..inside.len() - 1];
            }
            let end = inside.iter().position(|c| matches!(c, b' ' | b'\t' | b'\r' | b'\n')).unwrap_or(inside.len());
            let name = inside[..end].to_vec();
            if name.is_empty() {
                return None;
            }
            return Some(Tag { name, closing, empty });
        }
    }

    // The text up to the closing tag of the element just opened.
    fn text(&mut self, name: &[u8]) -> Option<Vec<u8>> {
        let closing = [b"</", name].concat();
        let mut result = Vec::new();
        loop {
            let next = find(self.text, b"<", self.position)?;
            if !decode(&self.text[self.position..next], &mut result) {
                return None;
            }
            self.position = next;
            if self.rest().starts_with(b"<![CDATA[") {
                let end = find(self.text, b"]]>", self.position)?;
                result.extend_from_slice(&self.text[self.position + 9..end]);
                self.position = end + 3;
                continue;
            }
            if self.skipped(b"<!--", b"-->") {
                continue;
            }
            if !self.rest().starts_with(&closing) {
                return None;
            }
            let tag = self.next_tag()?;
            if !tag.closing || tag.name != name {
                return None;
            }
            return Some(result);
        }
    }

    // Past the end of the element just opened.
    fn skip_element(&mut self, opened: &Tag) -> bool {
        if opened.empty {
            return true;
        }
        let mut depth = 1;
        while depth > 0 {
            let Some(tag) = self.next_tag() else { return false };
            if tag.closing {
                depth -= 1;
            } else if !tag.empty {
                depth += 1;
            }
        }
        true
    }

    fn skipped(&mut self, start: &[u8], end: &[u8]) -> bool {
        if !self.rest().starts_with(start) {
            return false;
        }
        self.position = match find(self.text, end, self.position + start.len()) {
            Some(found) => found + end.len(),
            None => self.text.len(),
        };
        true
    }

    // <!DOCTYPE ...>, whose internal subset in brackets may hold '>'.
    fn skip_declaration(&mut self) -> bool {
        let mut brackets = 0;
        for i in self.position + 2..self.text.len() {
            match self.text[i] {
                b'[' => brackets += 1,
                b']' => brackets -= 1,
                b'>' if brackets <= 0 => {
                    self.position = i + 1;
                    return true;
                }
                _ => {}
            }
        }
        false
    }
}

fn decode(text: &[u8], out: &mut Vec<u8>) -> bool {
    let mut i = 0;
    while i < text.len() {
        if text[i] != b'&' {
            out.push(text[i]);
            i += 1;
            continue;
        }
        let Some(end) = find(text, b";", i) else { return false };
        let entity = &text[i + 1..end];
        match entity {
            b"amp" => out.push(b'&'),
            b"lt" => out.push(b'<'),
            b"gt" => out.push(b'>'),
            b"quot" => out.push(b'"'),
            b"apos" => out.push(b'\''),
            _ if entity.len() > 1 && entity[0] == b'#' => {
                let hex = entity[1] == b'x' || entity[1] == b'X';
                let digits = &entity[if hex { 2 } else { 1 }..];
                match whole_number(digits, if hex { 16 } else { 10 }) {
                    Some(code) if code != 0 && code <= 0x10ffff && !(0xd800..0xe000).contains(&code) => {
                        append_utf8(out, code as u32)
                    }
                    _ => return false,
                }
            }
            _ => return false,
        }
        i = end + 1;
    }
    true
}

// The element the tag opened, which the reader is just past.
fn read_xml_value(reader: &mut XmlReader<'_>, opened: &Tag, depth: usize, budget: &mut usize) -> Option<Value> {
    if depth > MAXIMUM_DEPTH || *budget == 0 {
        return None;
    }
    *budget -= 1;

    let mut value = Value::default();
    match opened.name.as_slice() {
        b"string" => {
            let text_bytes = if opened.empty { Vec::new() } else { reader.text(b"string")? };
            value.kind = Kind::String;
            value.text = text(text_bytes);
            return Some(value);
        }
        b"array" => {
            value.kind = Kind::Array;
            if opened.empty {
                return Some(value);
            }
            loop {
                let tag = reader.next_tag()?;
                if tag.closing {
                    return (tag.name == b"array").then_some(value);
                }
                let element = read_xml_value(reader, &tag, depth + 1, budget)?;
                value.array.push(element);
            }
        }
        b"dict" => {
            value.kind = Kind::Dictionary;
            if opened.empty {
                return Some(value);
            }
            loop {
                let key = reader.next_tag()?;
                if key.closing && key.name == b"dict" {
                    return Some(value);
                }
                if key.closing || key.name != b"key" {
                    return None;
                }
                let name = if key.empty { Vec::new() } else { reader.text(b"key")? };
                let tag = reader.next_tag()?;
                if tag.closing {
                    return None;
                }
                let member = read_xml_value(reader, &tag, depth + 1, budget)?;
                value.members.push((text(name), member));
            }
        }
        b"true" | b"false" => {
            value.kind = Kind::Boolean;
            value.boolean = opened.name == b"true";
        }
        _ => {}
    }
    reader.skip_element(opened).then_some(value)
}

fn read_xml(data: &[u8]) -> Option<Value> {
    let mut reader = XmlReader { text: data, position: 0 };
    let mut root = reader.next_tag();
    if root.as_ref().is_some_and(|root| root.name == b"plist" && !root.closing && !root.empty) {
        root = reader.next_tag();
    }
    let root = root.filter(|root| !root.closing)?;
    let mut budget = MAXIMUM_VALUES;
    read_xml_value(&mut reader, &root, 0, &mut budget)
}

struct BinaryReader<'a> {
    data: &'a [u8],
    offset_size: usize,
    reference_size: usize,
    object_count: u64,
    offset_table: u64,
    budget: usize,
    exhausted: bool,
}

impl<'a> BinaryReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        BinaryReader {
            data,
            offset_size: 0,
            reference_size: 0,
            object_count: 0,
            offset_table: 0,
            budget: MAXIMUM_VALUES,
            exhausted: false,
        }
    }

    fn read(mut self) -> Option<Value> {
        if self.data.len() < 8 + 32 {
            return None;
        }
        let trailer = self.data.len() - 32;
        self.offset_size = usize::from(self.data[trailer + 6]);
        self.reference_size = usize::from(self.data[trailer + 7]);
        self.object_count = self.number(trailer + 8, 8);
        let top = self.number(trailer + 16, 8);
        self.offset_table = self.number(trailer + 24, 8);
        if !(1..=8).contains(&self.offset_size)
            || !(1..=8).contains(&self.reference_size)
            || self.offset_table >= trailer as u64
            || self.object_count > (trailer as u64 - self.offset_table) / self.offset_size as u64
        {
            return None;
        }
        let root = self.value(top, 0);
        if self.exhausted { None } else { root }
    }

    // Nothing for an object that cannot be read.
    fn value(&mut self, object: u64, depth: usize) -> Option<Value> {
        if depth > MAXIMUM_DEPTH || self.budget == 0 {
            self.exhausted = true;
            return None;
        }
        self.budget -= 1;

        let offset = self.object_offset(object)?;
        let marker = self.data[offset];
        let kind = marker >> 4;
        let mut result = Value::default();
        if marker == 0x08 || marker == 0x09 {
            result.kind = Kind::Boolean;
            result.boolean = marker == 0x09;
            return Some(result);
        }
        if kind == 0x5 || kind == 0x6 {
            result.kind = Kind::String;
            result.text = self.string(object)?;
            return Some(result);
        }
        if kind != 0xa && kind != 0xd {
            return Some(result);
        }

        let (count, start) = self.length(offset)?;
        let references: u64 = if kind == 0xd { 2 } else { 1 };
        if count > (self.offset_table - start as u64) / (references * self.reference_size as u64) {
            return None;
        }
        let reference = |reader: &Self, i: u64| reader.number(start + i as usize * reader.reference_size, reader.reference_size);

        if kind == 0xa {
            result.kind = Kind::Array;
            let mut i = 0;
            while i < count && !self.exhausted {
                let element = self.value(reference(self, i), depth + 1);
                result.array.push(element.unwrap_or_default());
                i += 1;
            }
            return Some(result);
        }

        result.kind = Kind::Dictionary;
        let mut i = 0;
        while i < count && !self.exhausted {
            let key = self.string(reference(self, i))?;
            let member = self.value(reference(self, count + i), depth + 1);
            result.members.push((key, member.unwrap_or_default()));
            i += 1;
        }
        Some(result)
    }

    // A big-endian number; bytes past the end read as zero.
    fn number(&self, position: usize, size: usize) -> u64 {
        (0..size).fold(0u64, |value, i| value << 8 | u64::from(self.data.get(position + i).copied().unwrap_or(0)))
    }

    fn object_offset(&self, object: u64) -> Option<usize> {
        if object >= self.object_count {
            return None;
        }
        let offset = self.number((self.offset_table + object * self.offset_size as u64) as usize, self.offset_size);
        (8..self.offset_table).contains(&offset).then_some(offset as usize)
    }

    // The element count in an object's marker, or in the integer after it,
    // and where the elements begin.
    fn length(&self, offset: usize) -> Option<(u64, usize)> {
        let info = self.data[offset] & 0xf;
        if info != 0xf {
            return Some((u64::from(info), offset + 1));
        }
        if offset as u64 + 2 > self.offset_table {
            return None;
        }
        let marker = self.data[offset + 1];
        if marker >> 4 != 0x1 || marker & 0xf > 3 {
            return None;
        }
        let size = 1usize << (marker & 0xf);
        if (offset + 2 + size) as u64 > self.offset_table {
            return None;
        }
        Some((self.number(offset + 2, size), offset + 2 + size))
    }

    fn string(&self, object: u64) -> Option<String> {
        let offset = self.object_offset(object)?;
        let kind = self.data[offset] >> 4;
        if kind != 0x5 && kind != 0x6 {
            return None;
        }
        let (count, start) = self.length(offset)?;
        let available = self.offset_table - start as u64;

        let mut result = Vec::new();
        if kind == 0x5 {
            if count > available {
                return None;
            }
            for i in 0..count as usize {
                append_utf8(&mut result, u32::from(self.data[start + i]));
            }
            return Some(text(result));
        }

        if count > available / 2 {
            return None;
        }
        let mut i = 0;
        while i < count as usize {
            let mut unit = self.number(start + i * 2, 2) as u32;
            if (0xd800..0xdc00).contains(&unit) && i + 1 < count as usize {
                let low = self.number(start + (i + 1) * 2, 2) as u32;
                if (0xdc00..0xe000).contains(&low) {
                    unit = 0x10000 + ((unit - 0xd800) << 10) + (low - 0xdc00);
                    i += 1;
                }
            }
            if (0xd800..0xe000).contains(&unit) {
                unit = 0xfffd;
            }
            append_utf8(&mut result, unit);
            i += 1;
        }
        Some(text(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Example//DTD PLIST 1.0//EN" "http://example.com/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleName</key>
	<string>Text &amp; Code &#x263A;</string>
	<!-- a comment -->
	<key>CFBundleIconFile</key>
	<string><![CDATA[Icon<1>]]></string>
	<key>LSUIElement</key>
	<true/>
	<key>Count</key>
	<integer>3</integer>
	<key>Types</key>
	<array><string>a</string><dict/><string/></array>
</dict>
</plist>
"#;

    #[test]
    fn reads_xml_lists() {
        let root = read(XML.as_bytes()).unwrap();
        assert_eq!(root.kind, Kind::Dictionary);
        assert_eq!(root.string("CFBundleName"), "Text & Code \u{263A}");
        assert_eq!(root.string("CFBundleIconFile"), "Icon<1>");
        assert!(root.flag("LSUIElement"));
        assert_eq!(root.find("Count").unwrap().kind, Kind::Other);
        assert_eq!(root.find("Types").unwrap().strings(), ["a", ""]);
        assert_eq!(root.string("Missing"), "");
    }

    #[test]
    fn refuses_malformed_xml() {
        assert!(read(b"<plist><dict><key>a</key></dict></plist>").is_none());
        assert!(read(b"<plist><dict><key>a</key><string>x</strin></dict></plist>").is_none());
        assert!(read(b"<plist><dict><key>a</key><string>&bogus;</string></dict></plist>").is_none());
        assert!(read(b"<plist><dict><key>a</key><string>&#0;</string></dict></plist>").is_none());
        assert!(read(b"").is_none());
        assert!(read(b"no markup").is_none());
        let deep = format!("{}{}", "<array>".repeat(70), "</array>".repeat(70));
        assert!(read(deep.as_bytes()).is_none());
        assert_eq!(read(b"<string>&#x41;&#66;</string>").unwrap().text, "AB");
    }

    // A dictionary of one string key and its ASCII string value, plus a
    // UTF-16 string and a boolean.
    fn binary() -> Vec<u8> {
        let mut data = b"bplist00".to_vec();
        let mut offsets = Vec::new();
        // 0: { 1: 2, 3: 4, 5: 6 }
        offsets.push(data.len());
        data.extend([0xd3, 1, 3, 5, 2, 4, 6]);
        offsets.push(data.len());
        data.extend(b"\x54Name");
        offsets.push(data.len());
        data.extend(b"\x56Editor");
        offsets.push(data.len());
        data.extend(b"\x56Native");
        offsets.push(data.len());
        data.extend([0x62, 0x00, 0xe9, 0xd8, 0x3d]);
        offsets.push(data.len());
        data.extend(b"\x54Flag");
        offsets.push(data.len());
        data.push(0x09);
        let table = data.len();
        data.extend(offsets.iter().map(|&offset| offset as u8));
        let mut trailer = [0u8; 32];
        trailer[6] = 1;
        trailer[7] = 1;
        trailer[8..16].copy_from_slice(&(offsets.len() as u64).to_be_bytes());
        trailer[24..32].copy_from_slice(&(table as u64).to_be_bytes());
        data.extend(trailer);
        data
    }

    #[test]
    fn reads_binary_lists() {
        let root = read(&binary()).unwrap();
        assert_eq!(root.kind, Kind::Dictionary);
        assert_eq!(root.string("Name"), "Editor");
        // A lone high surrogate becomes U+FFFD.
        assert_eq!(root.string("Native"), "\u{e9}\u{fffd}");
        assert!(root.flag("Flag"));

        let mut truncated = binary();
        truncated.truncate(30);
        assert!(read(&truncated).is_none());
    }
}
