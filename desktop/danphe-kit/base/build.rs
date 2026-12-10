// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! ICU names its functions after its major version, ucol_open_76 for ICU
//! 76; this finds the version installed, through pkg-config or its header,
//! and writes the declarations the locale and collation modules link
//! against, with the name of ICU's data package.

use std::env;
use std::fs;
use std::path::Path;
use std::process::Command;

// Library, function, and its parameters and result in Rust's terms.
// Handles are opaque (`*mut c_void`); UChar is u16, UBool i8, enums i32.
const FUNCTIONS: &[(&str, &str, &str)] = &[
    ("icuuc", "u_totitle", "(c: i32) -> i32"),
    ("icuuc", "uloc_addLikelySubtags", "(id: *const c_char, out: *mut c_char, capacity: i32, status: *mut i32) -> i32"),
    ("icuuc", "uloc_getLanguage", "(id: *const c_char, out: *mut c_char, capacity: i32, status: *mut i32) -> i32"),
    ("icuuc", "uloc_getCountry", "(id: *const c_char, out: *mut c_char, capacity: i32, status: *mut i32) -> i32"),
    ("icuuc", "uloc_getScript", "(id: *const c_char, out: *mut c_char, capacity: i32, status: *mut i32) -> i32"),
    ("icuuc", "uloc_getBaseName", "(id: *const c_char, out: *mut c_char, capacity: i32, status: *mut i32) -> i32"),
    (
        "icuuc",
        "uloc_setKeywordValue",
        "(keyword: *const c_char, value: *const c_char, buffer: *mut c_char, capacity: i32, status: *mut i32) -> i32",
    ),
    (
        "icuuc",
        "uloc_getKeywordValue",
        "(id: *const c_char, keyword: *const c_char, buffer: *mut c_char, capacity: i32, status: *mut i32) -> i32",
    ),
    (
        "icuuc",
        "uloc_getDisplayCountry",
        "(id: *const c_char, display: *const c_char, out: *mut u16, capacity: i32, status: *mut i32) -> i32",
    ),
    ("icuuc", "ures_open", "(package: *const c_char, id: *const c_char, status: *mut i32) -> *mut c_void"),
    ("icuuc", "ures_close", "(bundle: *mut c_void)"),
    (
        "icuuc",
        "ures_getByKeyWithFallback",
        "(bundle: *const c_void, key: *const c_char, fill: *mut c_void, status: *mut i32) -> *mut c_void",
    ),
    ("icuuc", "ures_getType", "(bundle: *const c_void) -> i32"),
    ("icuuc", "ures_getString", "(bundle: *const c_void, length: *mut i32, status: *mut i32) -> *const u16"),
    (
        "icuuc",
        "ures_getStringByIndex",
        "(bundle: *const c_void, index: i32, length: *mut i32, status: *mut i32) -> *const u16",
    ),
    (
        "icui18n",
        "udat_open",
        "(time: i32, date: i32, locale: *const c_char, zone: *const u16, zone_length: i32, pattern: *const u16, pattern_length: i32, status: *mut i32) -> *mut c_void",
    ),
    ("icui18n", "udat_close", "(format: *mut c_void)"),
    (
        "icui18n",
        "udat_toPattern",
        "(format: *const c_void, localized: i8, out: *mut u16, capacity: i32, status: *mut i32) -> i32",
    ),
    (
        "icui18n",
        "udat_getSymbols",
        "(format: *const c_void, kind: i32, index: i32, out: *mut u16, capacity: i32, status: *mut i32) -> i32",
    ),
    (
        "icui18n",
        "ucal_open",
        "(zone: *const u16, zone_length: i32, locale: *const c_char, kind: i32, status: *mut i32) -> *mut c_void",
    ),
    ("icui18n", "ucal_close", "(calendar: *mut c_void)"),
    ("icui18n", "ucal_getAttribute", "(calendar: *const c_void, attribute: i32) -> i32"),
    ("icui18n", "ucal_getDayOfWeekType", "(calendar: *const c_void, day: i32, status: *mut i32) -> i32"),
    ("icui18n", "ucal_getDefaultTimeZone", "(out: *mut u16, capacity: i32, status: *mut i32) -> i32"),
    (
        "icui18n",
        "ucal_setDateTime",
        "(calendar: *mut c_void, year: i32, month: i32, day: i32, hour: i32, minute: i32, second: i32, status: *mut i32)",
    ),
    ("icui18n", "ucal_inDaylightTime", "(calendar: *const c_void, status: *mut i32) -> i8"),
    (
        "icui18n",
        "ucal_getTimeZoneDisplayName",
        "(calendar: *const c_void, kind: i32, locale: *const c_char, out: *mut u16, capacity: i32, status: *mut i32) -> i32",
    ),
    (
        "icui18n",
        "unum_open",
        "(style: i32, pattern: *const u16, pattern_length: i32, locale: *const c_char, parse_error: *mut c_void, status: *mut i32) -> *mut c_void",
    ),
    ("icui18n", "unum_close", "(format: *mut c_void)"),
    (
        "icui18n",
        "unum_getSymbol",
        "(format: *const c_void, symbol: i32, out: *mut u16, capacity: i32, status: *mut i32) -> i32",
    ),
    (
        "icui18n",
        "unumf_openForSkeletonAndLocale",
        "(skeleton: *const u16, length: i32, locale: *const c_char, status: *mut i32) -> *mut c_void",
    ),
    ("icui18n", "unumf_openResult", "(status: *mut i32) -> *mut c_void"),
    (
        "icui18n",
        "unumf_formatDouble",
        "(formatter: *const c_void, value: f64, result: *mut c_void, status: *mut i32)",
    ),
    (
        "icui18n",
        "unumf_resultToString",
        "(result: *const c_void, out: *mut u16, capacity: i32, status: *mut i32) -> i32",
    ),
    ("icui18n", "unumf_close", "(formatter: *mut c_void)"),
    ("icui18n", "unumf_closeResult", "(result: *mut c_void)"),
    ("icui18n", "ulocdata_getMeasurementSystem", "(id: *const c_char, status: *mut i32) -> i32"),
    (
        "icui18n",
        "uldn_openForContext",
        "(locale: *const c_char, contexts: *mut i32, length: i32, status: *mut i32) -> *mut c_void",
    ),
    (
        "icui18n",
        "uldn_localeDisplayName",
        "(names: *const c_void, id: *const c_char, out: *mut u16, capacity: i32, status: *mut i32) -> i32",
    ),
    ("icui18n", "uldn_close", "(names: *mut c_void)"),
    ("icui18n", "ucol_open", "(id: *const c_char, status: *mut i32) -> *mut c_void"),
    ("icui18n", "ucol_close", "(collator: *mut c_void)"),
    ("icui18n", "ucol_setAttribute", "(collator: *mut c_void, attribute: i32, value: i32, status: *mut i32)"),
    (
        "icui18n",
        "ucol_strcollUTF8",
        "(collator: *const c_void, a: *const c_char, a_length: i32, b: *const c_char, b_length: i32, status: *mut i32) -> i32",
    ),
    (
        "icui18n",
        "ucol_getSortKey",
        "(collator: *const c_void, text: *const u16, length: i32, key: *mut u8, capacity: i32) -> i32",
    ),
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
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    let major = from_pkg_config()
        .or_else(from_header)
        .expect("ICU's development files are needed: pkg-config finds no icu-uc and there is no unicode/uvernum.h");

    let mut declarations = String::new();
    for library in ["icuuc", "icui18n"] {
        declarations.push_str(&format!("#[link(name = \"{library}\")]\nunsafe extern \"C\" {{\n"));
        for (_, function, signature) in FUNCTIONS.iter().filter(|(l, _, _)| *l == library) {
            declarations
                .push_str(&format!("    #[link_name = \"{function}_{major}\"]\n    pub fn {function}{signature};\n"));
        }
        declarations.push_str("}\n");
    }
    // The data package, as U_ICUDATA_NAME: named after the byte order.
    let order = if env::var("CARGO_CFG_TARGET_ENDIAN").as_deref() == Ok("big") { 'b' } else { 'l' };
    declarations.push_str(&format!("pub const DATA_NAME: &str = \"icudt{major}{order}\";\n"));
    let out = env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    fs::write(Path::new(&out).join("icu_functions.rs"), declarations).expect("cannot write the ICU declarations");
}
