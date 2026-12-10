// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! ICU names its functions after its major version, u_charType_76 for ICU
//! 76; this finds the version installed, through pkg-config or its header,
//! and writes the declarations the city database links against, with the
//! name of ICU's data package.

use std::env;
use std::fs;
use std::path::Path;
use std::process::Command;

// Function, and its parameters and result in Rust's terms. Handles are
// opaque (`*mut c_void`); UChar is u16, enums i32.
const FUNCTIONS: &[(&str, &str)] = &[
    ("u_charType", "(c: i32) -> i8"),
    ("u_strFoldCase", "(out: *mut u16, capacity: i32, text: *const u16, length: i32, options: u32, status: *mut i32) -> i32"),
    ("unorm2_getNFDInstance", "(status: *mut i32) -> *const c_void"),
    (
        "unorm2_normalize",
        "(normalizer: *const c_void, text: *const u16, length: i32, out: *mut u16, capacity: i32, status: *mut i32) -> i32",
    ),
    (
        "uloc_getDisplayCountry",
        "(id: *const c_char, display: *const c_char, out: *mut u16, capacity: i32, status: *mut i32) -> i32",
    ),
    ("ures_open", "(package: *const c_char, id: *const c_char, status: *mut i32) -> *mut c_void"),
    ("ures_close", "(bundle: *mut c_void)"),
    (
        "ures_getByKeyWithFallback",
        "(bundle: *const c_void, key: *const c_char, fill: *mut c_void, status: *mut i32) -> *mut c_void",
    ),
    ("ures_getType", "(bundle: *const c_void) -> i32"),
    ("ures_getString", "(bundle: *const c_void, length: *mut i32, status: *mut i32) -> *const u16"),
];

fn from_pkg_config() -> Option<String> {
    let program = env::var("PKG_CONFIG").unwrap_or_else(|_| "pkg-config".to_owned());
    let output = Command::new(program).args(["--modversion", "icu-uc"]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let version = String::from_utf8(output.stdout).ok()?;
    let major = version.trim().split('.').next()?.to_owned();
    (!major.is_empty() && major.bytes().all(|c| c.is_ascii_digit())).then_some(major)
}

fn from_header() -> Option<String> {
    let header = fs::read_to_string("/usr/include/unicode/uvernum.h").ok()?;
    header.lines().find_map(|line| {
        let number = line.strip_prefix("#define U_ICU_VERSION_MAJOR_NUM")?.trim();
        number.bytes().all(|c| c.is_ascii_digit()).then(|| number.to_owned())
    })
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG");
    let major = from_pkg_config()
        .or_else(from_header)
        .expect("ICU's development files are needed: pkg-config finds no icu-uc and there is no unicode/uvernum.h");
    let mut declarations = String::from("#[link(name = \"icuuc\")]\nunsafe extern \"C\" {\n");
    for (function, signature) in FUNCTIONS {
        declarations.push_str(&format!("    #[link_name = \"{function}_{major}\"]\n    pub fn {function}{signature};\n"));
    }
    declarations.push_str("}\n");
    let order = if env::var("CARGO_CFG_TARGET_ENDIAN").as_deref() == Ok("big") { 'b' } else { 'l' };
    declarations.push_str(&format!("pub const DATA_NAME: &str = \"icudt{major}{order}\";\n"));
    let out = env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    fs::write(Path::new(&out).join("icu_functions.rs"), declarations).expect("cannot write the ICU declarations");
}
