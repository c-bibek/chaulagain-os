// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! ICU names its functions after its major version, uloc_getName_76 for
//! ICU 76; this finds the version installed, through pkg-config or its
//! header, and writes the declarations the program links against.

use std::env;
use std::fs;
use std::path::Path;
use std::process::Command;

const FUNCTIONS: &[&str] = &["uloc_getName", "uloc_getLanguage", "uloc_getScript", "uloc_getCountry", "uloc_addLikelySubtags"];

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

    let mut declarations = String::from("#[link(name = \"icuuc\")]\nunsafe extern \"C\" {\n");
    for function in FUNCTIONS {
        declarations.push_str(&format!(
            "    #[link_name = \"{function}_{major}\"]\n    pub fn {function}(locale_id: *const c_char, result: *mut c_char, capacity: i32, status: *mut i32) -> i32;\n"
        ));
    }
    declarations.push_str("}\n");
    let out = env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    fs::write(Path::new(&out).join("icu_functions.rs"), declarations).expect("cannot write the ICU declarations");
}
