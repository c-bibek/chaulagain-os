// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Reading a folder's arrangement from the .DS_Store file a disk image carries.

mod common;

use common::{Directory, write_file};
use danphe_filemanager_core::dsstore::{Background, parse_folder_layout};

fn put32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn put16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn put_at(out: &mut Vec<u8>, offset: usize, bytes: &[u8]) {
    if out.len() < offset + bytes.len() {
        out.resize(offset + bytes.len(), 0);
    }
    out[offset..offset + bytes.len()].copy_from_slice(bytes);
}

fn utf16(ascii: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for c in ascii.bytes() {
        put16(&mut out, u16::from(c));
    }
    out
}

// A binary property list of one dictionary whose values are integers,
// strings or data, as the platform's file manager writes its view options.
struct PlistMember {
    key: &'static str,
    kind: char,
    number: i64,
    bytes: Vec<u8>,
}

fn member(key: &'static str, kind: char, number: i64, bytes: &[u8]) -> PlistMember {
    PlistMember { key, kind, number, bytes: bytes.to_vec() }
}

fn counted(marker: u8, bytes: &[u8]) -> Vec<u8> {
    let mut object = Vec::new();
    if bytes.len() < 15 {
        object.push(marker | bytes.len() as u8);
    } else {
        object.push(marker | 0x0f);
        object.push(0x11);
        put16(&mut object, bytes.len() as u16);
    }
    object.extend_from_slice(bytes);
    object
}

fn binary_plist(members: &[PlistMember]) -> Vec<u8> {
    let mut objects: Vec<Vec<u8>> = Vec::new();
    let mut dictionary = vec![0xd0 | members.len() as u8];
    for i in 0..members.len() {
        dictionary.push(1 + i as u8);
    }
    for i in 0..members.len() {
        dictionary.push((1 + members.len() + i) as u8);
    }
    objects.push(dictionary);
    for member in members {
        objects.push(counted(0x50, member.key.as_bytes()));
    }
    for member in members {
        let mut object = Vec::new();
        match member.kind {
            'b' => object.push(if member.number != 0 { 0x09 } else { 0x08 }),
            'i' => {
                object.push(0x13);
                object.extend_from_slice(&member.number.to_be_bytes());
            }
            'r' => {
                object.push(0x23);
                let value = member.number as f64 / 1000.0;
                object.extend_from_slice(&value.to_bits().to_be_bytes());
            }
            kind => object = counted(if kind == 's' { 0x50 } else { 0x40 }, &member.bytes),
        }
        objects.push(object);
    }

    let mut out = b"bplist00".to_vec();
    let mut offsets: Vec<u16> = Vec::new();
    for object in &objects {
        offsets.push(out.len() as u16);
        out.extend_from_slice(object);
    }
    let table = out.len();
    for offset in offsets {
        put16(&mut out, offset);
    }
    out.extend_from_slice(&[0; 6]);
    out.push(2);
    out.push(1);
    for value in [objects.len() as u64, 0, table as u64] {
        out.extend_from_slice(&value.to_be_bytes());
    }
    out
}

// An alias record of version 2 to a file, with its path from the volume's root.
fn alias(name: &str, path: &str) -> Vec<u8> {
    let mut out = vec![0u8; 150];
    out[6] = 0;
    out[7] = 2;
    out[50] = name.len() as u8;
    put_at(&mut out, 51, name.as_bytes());
    put16(&mut out, 18);
    put16(&mut out, path.len() as u16);
    out.extend_from_slice(path.as_bytes());
    if path.len() & 1 != 0 {
        out.push(0);
    }
    put16(&mut out, 0xffff);
    put16(&mut out, 0);
    out
}

fn record(name: &str, code: &str, kind: &str, value: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    put32(&mut out, name.len() as u32);
    out.extend_from_slice(&utf16(name));
    out.extend_from_slice(code.as_bytes());
    out.extend_from_slice(kind.as_bytes());
    if kind == "blob" {
        put32(&mut out, value.len() as u32);
    }
    out.extend_from_slice(value);
    out
}

fn location(x: u32, y: u32) -> Vec<u8> {
    let mut out = Vec::new();
    put32(&mut out, x);
    put32(&mut out, y);
    out.extend_from_slice(&[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00]);
    out
}

// The allocator's file: a root block, the B-tree's header and one leaf.
fn store(records: &[Vec<u8>]) -> Vec<u8> {
    let mut file = Vec::new();
    put32(&mut file, 1);
    file.extend_from_slice(b"Bud1");
    put32(&mut file, 0x800);
    put32(&mut file, 0x800);
    put32(&mut file, 0x800);
    file.extend_from_slice(&[0; 16]);

    let mut root = Vec::new();
    put32(&mut root, 3);
    put32(&mut root, 0);
    put32(&mut root, 0x800 | 11);
    put32(&mut root, 0x1000 | 5);
    put32(&mut root, 0x2000 | 12);
    root.extend_from_slice(&vec![0; 253 * 4]);
    put32(&mut root, 1);
    root.push(4);
    root.extend_from_slice(b"DSDB");
    put32(&mut root, 1);
    put_at(&mut file, 4 + 0x800, &root);

    let mut header = Vec::new();
    for value in [2u32, 0, records.len() as u32, 1, 0x1000] {
        put32(&mut header, value);
    }
    put_at(&mut file, 4 + 0x1000, &header);

    let mut leaf = Vec::new();
    put32(&mut leaf, 0);
    put32(&mut leaf, records.len() as u32);
    for entry in records {
        leaf.extend_from_slice(entry);
    }
    put_at(&mut file, 4 + 0x2000, &leaf);
    file.resize(4 + 0x3000, 0);
    file
}

#[test]
fn reads_the_window_the_icons_and_the_picture() {
    let volume = Directory::new();
    std::fs::create_dir_all(volume.file_path(".background")).unwrap();
    assert!(write_file(&volume.file_path(".background/Install.png"), "png"));
    assert!(write_file(&volume.file_path(".background/Other.png"), "png"));

    let data = store(&[
        record(".", "bwsp", "blob", &binary_plist(&[member("WindowBounds", 's', 0, b"{{200, 120}, {640, 400}}")])),
        record(
            ".",
            "icvp",
            "blob",
            &binary_plist(&[
                member("iconSize", 'r', 128000, b""),
                member("textSize", 'r', 16000, b""),
                member("labelOnBottom", 'b', 0, b""),
                member("backgroundType", 'i', 2, b""),
                member("backgroundImageAlias", 'd', 0, &alias("Other.png", "/.background/Other.png")),
            ]),
        ),
        record(".", "vSrn", "long", &[0, 0, 0, 1]),
        record("Applications", "Iloc", "blob", &location(480, 190)),
        record("Editor.app", "Iloc", "blob", &location(160, 190)),
    ]);
    let layout = parse_folder_layout(&data, &volume.path()).expect("a layout");
    assert_eq!(layout.window_size.width, 640.0);
    assert_eq!(layout.window_size.height, 400.0);
    assert_eq!(layout.icon_size, 128.0);
    assert_eq!(layout.text_size, 16.0);
    assert!(!layout.label_on_bottom);
    assert_eq!(layout.background, Background::Picture);
    assert_eq!(layout.picture, volume.file_path(".background/Other.png"));
    assert_eq!(layout.positions.len(), 2);
    assert_eq!(layout.positions["Editor.app"].x, 160.0);
    assert_eq!(layout.positions["Applications"].y, 190.0);
}

#[test]
fn finds_the_picture_in_its_folder_and_reads_colours() {
    let volume = Directory::new();
    std::fs::create_dir_all(volume.file_path(".background")).unwrap();
    assert!(write_file(&volume.file_path(".background/Drag.tiff"), "tiff"));

    // An alias whose path is gone: the folder's only picture.
    let picture = store(&[
        record(
            ".",
            "icvp",
            "blob",
            &binary_plist(&[
                member("backgroundType", 'i', 2, b""),
                member("backgroundImageAlias", 'd', 0, &alias("Gone.png", "/Gone.png")),
            ]),
        ),
        record("Editor.app", "Iloc", "blob", &location(100, 100)),
    ]);
    let found = parse_folder_layout(&picture, &volume.path()).expect("a layout");
    assert_eq!(found.picture, volume.file_path(".background/Drag.tiff"));
    assert_eq!(found.icon_size, 0.0);
    assert_eq!(found.text_size, 0.0);
    assert!(found.label_on_bottom);
    assert_eq!(found.window_size.width, 0.0);

    let colour = store(&[
        record(
            ".",
            "icvp",
            "blob",
            &binary_plist(&[
                member("backgroundType", 'i', 1, b""),
                member("backgroundColorRed", 'r', 1000, b""),
                member("backgroundColorGreen", 'r', 500, b""),
                member("backgroundColorBlue", 'r', 0, b""),
            ]),
        ),
        record("Editor.app", "Iloc", "blob", &location(100, 100)),
    ]);
    let coloured = parse_folder_layout(&colour, &volume.path()).expect("a layout");
    assert_eq!(coloured.background, Background::Color);
    assert_eq!(coloured.color.r, 255);
    assert_eq!(coloured.color.g, 128);
    assert_eq!(coloured.color.b, 0);
}

#[test]
fn refuses_what_is_no_store_or_places_nothing() {
    assert!(parse_folder_layout(b"", "/").is_none());
    assert!(parse_folder_layout(&[b'x'; 64], "/").is_none());
    assert!(parse_folder_layout(&store(&[record(".", "vSrn", "long", &[0, 0, 0, 1])]), "/").is_none());
    // A truncated file.
    let whole = store(&[record("Editor.app", "Iloc", "blob", &location(1, 2))]);
    assert!(parse_folder_layout(&whole[..0x900], "/").is_none());
}
