// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#![cfg(feature = "files")]

use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::process::{Command, Stdio};

use danphe_base::paths;
use danphe_framework::files::internal;

const USER_PACKAGE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<mime-info xmlns="http://www.freedesktop.org/standards/shared-mime-info">
  <mime-type type="text/x-matlab"><glob-deleteall/><glob pattern="*.mlab"/></mime-type>
  <mime-type type="text/x-makefile"><glob-deleteall/></mime-type>
  <mime-type type="text/troff"><glob-deleteall/></mime-type>
  <mime-type type="video/mp2t"><glob-deleteall/><glob pattern="*.m2ts"/></mime-type>
  <mime-type type="application/x-danphe-test">
    <glob pattern="*.ts"/>
    <magic priority="90"><match type="string" value="DANPHE" offset="0:64"/></magic>
  </mime-type>
</mime-info>
"#;

#[test]
fn local_directory_deletes_system_globs() {
    let update = paths::find_executable("update-mime-database");
    if update.is_empty() {
        eprintln!("skipped: update-mime-database is not installed");
        return;
    }

    let data = tempfile::tempdir().unwrap();
    let packages_dir = data.path().join("mime/packages");
    fs::create_dir_all(&packages_dir).unwrap();
    fs::write(packages_dir.join("test.xml"), USER_PACKAGE).unwrap();

    let status = Command::new(&update)
        .arg(data.path().join("mime"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());

    internal::set_user_data_directory(&data.path().to_string_lossy());

    let dir = tempfile::tempdir().unwrap();
    let mut m2ts = vec![0x47u8];
    m2ts.resize(188, 0);
    let files: &[(&str, &[u8], &str)] = &[
        ("Makefile", b"all:\n", "text/plain"),
        ("GNUmakefile", b"all:\n", "text/plain"),
        ("function.m", b"function y = f(x)\nend\n", "text/x-objcsrc"),
        ("script.mlab", b"x = 1\n", "text/x-matlab"),
        ("page.1", b"plain words\n", "application/x-troff-man"),
        ("libsample.so.6", b"\x7fELF", "application/x-troff-man"),
        ("video.ts", b"xxDANPHExx", "application/x-danphe-test"),
        ("strings.ts", b"<?xml version=\"1.0\"?>\n<TS version=\"2.1\"></TS>\n", "text/vnd.trolltech.linguist"),
        ("clip.m2ts", &m2ts, "video/mp2t"),
        ("marked", b"xxDANPHExx", "application/x-danphe-test"),
        ("photo.jpg", b"\xff\xd8\xff\xe0", "image/jpeg"),
    ];

    for &(name, contents, expected) in files {
        let path = dir.path().join(name);
        fs::write(&path, contents).unwrap();
        let actual = internal::mime_type_for_file(path.as_os_str().as_bytes());
        assert_eq!(format!("{name} {actual}"), format!("{name} {expected}"));
    }

    let makefile = dir.path().join("Makefile");
    assert_ne!(internal::mime_type_for_file(makefile.as_os_str().as_bytes()), "text/x-makefile");
    assert_eq!(internal::sniffer_canonical_name("application/x-danphe-test"), "application/x-danphe-test");

    internal::set_user_data_directory("");
}
