// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The Wayland protocols the recorder speaks, generated from the system's
//! wayland-protocols files (1.39 or newer), as the compositor reads them.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Each protocol: its module, its file under wayland-protocols, and the
/// modules whose interfaces it refers to.
const PROTOCOLS: [(&str, &str, &[&str]); 5] = [
    ("linux_dmabuf_v1", "stable/linux-dmabuf/linux-dmabuf-v1.xml", &[]),
    ("xdg_output_unstable_v1", "unstable/xdg-output/xdg-output-unstable-v1.xml", &[]),
    ("ext_foreign_toplevel_list_v1", "staging/ext-foreign-toplevel-list/ext-foreign-toplevel-list-v1.xml", &[]),
    (
        "ext_image_capture_source_v1",
        "staging/ext-image-capture-source/ext-image-capture-source-v1.xml",
        &["ext_foreign_toplevel_list_v1"],
    ),
    (
        "ext_image_copy_capture_v1",
        "staging/ext-image-copy-capture/ext-image-copy-capture-v1.xml",
        &["ext_image_capture_source_v1"],
    ),
];

fn pkg_config(arguments: &[&str]) -> Option<String> {
    let output = Command::new("pkg-config").args(arguments).output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn protocols_directory() -> PathBuf {
    if let Some(directory) = env::var_os("DANPHE_WAYLAND_PROTOCOLS_DIR") {
        return directory.into();
    }
    if pkg_config(&["--exists", "wayland-protocols"]).is_some() {
        if pkg_config(&["--atleast-version=1.39", "wayland-protocols"]).is_none() {
            panic!("wayland-protocols 1.39 or newer is needed");
        }
        if let Some(directory) = pkg_config(&["--variable=pkgdatadir", "wayland-protocols"]) {
            return directory.into();
        }
    }
    "/usr/share/wayland-protocols".into()
}

/// Client or server code for every protocol, as `include!`d by the crate
/// (client) or its tests (server).
fn generate(directory: &Path, side: &str) -> String {
    let (crate_name, generator) = match side {
        "client" => ("wayland_client", "generate_client_code"),
        _ => ("wayland_server", "generate_server_code"),
    };
    let mut code = String::new();
    for (module, file, imports) in PROTOCOLS {
        let path = directory.join(file);
        let path = path.to_str().expect("a protocol path in UTF-8");
        let uses: String = imports.iter().map(|import| format!("use super::{import}::*;\n")).collect();
        let interface_uses: String =
            imports.iter().map(|import| format!("use super::super::{import}::__interfaces::*;\n")).collect();
        code += &format!(
            "pub mod {module} {{
    #![allow(dead_code, non_camel_case_types, unused_unsafe, unused_variables, non_upper_case_globals,
             non_snake_case, unused_imports, missing_docs, clippy::all)]
    use {crate_name};
    use {crate_name}::protocol::*;
    {uses}
    pub mod __interfaces {{
        use {crate_name}::protocol::__interfaces::*;
        {interface_uses}
        wayland_scanner::generate_interfaces!({path:?});
    }}
    use self::__interfaces::*;
    wayland_scanner::{generator}!({path:?});
}}
"
        );
    }
    code
}

fn main() {
    let directory = protocols_directory();
    for (_, file, _) in PROTOCOLS {
        let path = directory.join(file);
        assert!(path.is_file(), "{} is missing", path.display());
        println!("cargo:rerun-if-changed={}", path.display());
    }
    println!("cargo:rerun-if-env-changed=DANPHE_WAYLAND_PROTOCOLS_DIR");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("client_protocols.rs"), generate(&directory, "client")).unwrap();
    fs::write(out.join("server_protocols.rs"), generate(&directory, "server")).unwrap();
}
