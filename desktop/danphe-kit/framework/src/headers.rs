// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Checks of the C declarations bound by hand against the headers: each
//! tests/headers/<name>.c prints sizes, offsets and constants from the C
//! side, <name>.expected is what it printed with Debian 13's headers, and
//! the tests compare both with the Rust declarations.

use std::path::Path;
use std::process::Command;

/// Compares `declared` with the expected lines, and with what the C
/// program prints when a compiler and the headers are at hand. Without
/// them the second check is skipped; with them, a program that does not
/// build fails the test.
pub fn check(name: &str, declared: &str, pkg_config: &[&str]) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/headers");
    let expected = std::fs::read_to_string(root.join(format!("{name}.expected"))).unwrap();
    compare(declared, &expected, "Debian 13's headers");

    let mut flags = String::new();
    if !pkg_config.is_empty() {
        let output = Command::new("pkg-config").arg("--cflags").args(pkg_config).output();
        match output.ok().filter(|output| output.status.success()) {
            Some(output) => flags = String::from_utf8_lossy(&output.stdout).into_owned(),
            None => {
                eprintln!("skipped: no pkg-config or development packages for {name}");
                return;
            }
        }
    }
    let directory = std::env::temp_dir().join(format!("danphe-framework-headers-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let program = directory.join(name);
    let compiled = Command::new("cc")
        .arg("-o")
        .arg(&program)
        .arg(root.join(format!("{name}.c")))
        .args(flags.split_whitespace())
        .status();
    match compiled {
        Err(_) => {
            eprintln!("skipped: no C compiler for the {name} headers");
        }
        Ok(status) => {
            assert!(status.success(), "the {name} header check program does not build");
            let output = Command::new(&program).output().unwrap();
            compare(declared, &String::from_utf8(output.stdout).unwrap(), "the headers installed");
        }
    }
    let _ = std::fs::remove_dir_all(&directory);
}

fn compare(declared: &str, theirs: &str, what: &str) {
    for (line, (ours, theirs)) in declared.lines().zip(theirs.lines()).enumerate() {
        assert_eq!(ours, theirs, "line {} differs from {what}", line + 1);
    }
    assert_eq!(declared.lines().count(), theirs.lines().count(), "{what} list another number of lines");
}
