// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The files part folds and lowers names with the system's ICU, as the
//! rest of the desktop does, and ICU names its functions after its major
//! version (u_strFoldCase_76 for ICU 76): this finds the version installed
//! and writes the declarations. The pdf part links PDFium, a library of its
//! own: PDFIUM_LIB_DIR names the folder of libpdfium, else the system's
//! library folders are searched.

use std::env;
use std::fs;
use std::path::Path;
use std::process::Command;

const FUNCTIONS: &[(&str, &str)] = &[
    ("u_strFoldCase", "(dest: *mut u16, capacity: i32, source: *const u16, length: i32, options: u32, status: *mut i32) -> i32"),
    ("u_isdigit", "(c: i32) -> i8"),
];

fn icu_major() -> Option<String> {
    let program = env::var("PKG_CONFIG").unwrap_or_else(|_| "pkg-config".to_owned());
    if let Ok(output) = Command::new(program).args(["--modversion", "icu-uc"]).output() {
        if output.status.success() {
            let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            let major = version.split('.').next().unwrap_or("").to_owned();
            if !major.is_empty() && major.bytes().all(|c| c.is_ascii_digit()) {
                return Some(major);
            }
        }
    }
    let header = fs::read_to_string("/usr/include/unicode/uvernum.h").ok()?;
    header.lines().find_map(|line| {
        let number = line.strip_prefix("#define U_ICU_VERSION_MAJOR_NUM")?.trim();
        number.bytes().all(|c| c.is_ascii_digit()).then(|| number.to_owned())
    })
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG");
    println!("cargo:rerun-if-env-changed=PDFIUM_LIB_DIR");
    let out = env::var("OUT_DIR").expect("cargo sets OUT_DIR");

    if env::var_os("CARGO_FEATURE_FILES").is_some() {
        let major = icu_major()
            .expect("ICU's development files are needed: pkg-config finds no icu-uc and there is no unicode/uvernum.h");
        let mut declarations = String::from("#[link(name = \"icuuc\")]\nunsafe extern \"C\" {\n");
        for (function, signature) in FUNCTIONS {
            declarations.push_str(&format!("    #[link_name = \"{function}_{major}\"]\n    pub fn {function}{signature};\n"));
        }
        declarations.push_str("}\n");
        fs::write(Path::new(&out).join("icu_case.rs"), declarations).expect("cannot write the ICU declarations");
    }

    if env::var_os("CARGO_FEATURE_PDF").is_some() {
        let mut is_static = false;
        if let Ok(directory) = env::var("PDFIUM_LIB_DIR") {
            println!("cargo:rustc-link-search=native={directory}");
            is_static = Path::new(&directory).join("libpdfium.a").is_file();
        }
        if is_static {
            println!("cargo:rustc-link-lib=static=pdfium");
        } else {
            println!("cargo:rustc-link-lib=pdfium");
        }
        let program = env::var("PKG_CONFIG").unwrap_or_else(|_| "pkg-config".to_owned());
        let modules = [
            "fontconfig",
            "freetype2",
            "harfbuzz-subset",
            "lcms2",
            "libopenjp2",
            "libjpeg",
            "zlib",
            "icu-uc",
            "libhwy",
            "absl_flat_hash_set",
            "absl_inlined_vector",
            "absl_cleanup",
        ];
        let mut linked_fontconfig = false;
        if let Ok(output) = Command::new(program).arg("--libs").args(modules).output() {
            if output.status.success() {
                for flag in String::from_utf8_lossy(&output.stdout).split_whitespace() {
                    if let Some(dir) = flag.strip_prefix("-L") {
                        println!("cargo:rustc-link-search=native={dir}");
                    } else if let Some(lib) = flag.strip_prefix("-l") {
                        if lib == "fontconfig" {
                            linked_fontconfig = true;
                        }
                        println!("cargo:rustc-link-lib={lib}");
                    }
                }
            }
        }
        if !linked_fontconfig {
            println!("cargo:rustc-link-lib=fontconfig");
        }
        if is_static {
            println!("cargo:rustc-link-lib=stdc++");
        }
    }
}
