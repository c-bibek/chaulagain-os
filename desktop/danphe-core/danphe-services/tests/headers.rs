// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The constants the services take from C headers, against the headers
//! installed: linux/i2c-dev.h, systemd/sd-journal.h and fontconfig.h. Without a C
//! compiler or the headers the test says so and passes; with them, the check
//! program must build.

use std::path::Path;
use std::process::Command;

// Builds the check program, or None when there is no C compiler or one of
// the headers is missing.
fn compile(source: &Path, program: &Path, headers: &[&str]) -> Option<()> {
    if let Some(missing) = headers.iter().find(|header| !Path::new("/usr/include").join(header).exists()) {
        eprintln!("skipped: no {missing}");
        return None;
    }
    match Command::new("cc").arg(source).arg("-o").arg(program).status() {
        Err(_) => {
            eprintln!("skipped: no C compiler");
            None
        }
        Ok(status) => {
            assert!(status.success(), "the check program does not build");
            Some(())
        }
    }
}

#[test]
fn constants_match_the_installed_headers() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("headers.c");
    let program = directory.path().join("headers");
    std::fs::write(
        &source,
        "#include <stdio.h>\n#include <linux/i2c-dev.h>\n#include <systemd/sd-journal.h>\n\
         int main(void) { printf(\"%d %d\\n\", (int)I2C_SLAVE, (int)SD_JOURNAL_LOCAL_ONLY); return 0; }\n",
    )
    .unwrap();
    if compile(&source, &program, &["linux/i2c-dev.h", "systemd/sd-journal.h"]).is_none() {
        return;
    }
    let output = Command::new(&program).output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        text.trim(),
        format!("{} {}", danphe_services::brightness::I2C_SLAVE, danphe_services::journal::SD_JOURNAL_LOCAL_ONLY)
    );
}

#[test]
fn the_font_list_layout_matches_fontconfig_h() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("fontconfig.c");
    let program = directory.path().join("fontconfig");
    std::fs::write(
        &source,
        "#include <stdio.h>\n#include <stddef.h>\n#include <fontconfig/fontconfig.h>\n\
         int main(void) { printf(\"%zu %zu %d\\n\", sizeof(FcFontSet), offsetof(FcFontSet, fonts), (int)FcResultMatch); return 0; }\n",
    )
    .unwrap();
    if compile(&source, &program, &["fontconfig/fontconfig.h"]).is_none() {
        return;
    }
    let output = Command::new(&program).output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    let (size, fonts) = danphe_services::appearance::font_set_layout();
    assert_eq!(text.trim(), format!("{size} {fonts} 0"));
}
