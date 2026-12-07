// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The switches programs built on the common browser engine are started
//! with: browsers, and applications that ship the engine to draw their
//! windows. Danphe Browser is one.

use std::path::Path;

use danphe_base::paths;

// Resources the engine ships beside its binary, which no other program
// carries together: its ICU data and its main resource pack.
const ENGINE_RESOURCES: [&str; 2] = ["icudtl.dat", "resources.pak"];

const SWITCH: &str = "--disable-font-subpixel-positioning";

fn has_engine_resources(folder: &Path) -> bool {
    ENGINE_RESOURCES.iter().all(|resource| folder.join(resource).exists())
}

/// Whether the program is built on the browser engine, judged by the
/// resources shipped beside its binary.
pub fn is_browser_engine_program(program: &str) -> bool {
    let path = if program.contains('/') { program.to_owned() } else { paths::find_executable(program) };
    if path.is_empty() {
        return false;
    }
    let Ok(binary) = std::fs::canonicalize(&path) else { return false };

    // Distribution wrapper scripts in /usr/bin run the real binary from
    // /usr/lib/<name>.
    let beside = binary.parent().is_some_and(has_engine_resources);
    beside || binary.file_name().is_some_and(|name| has_engine_resources(&Path::new("/usr/lib").join(name)))
}

/// The command with the switches programs on the browser engine are
/// started with.
pub fn with_browser_engine_switches(command: &[String]) -> Vec<String> {
    let mut result = command.to_vec();
    if command.first().is_some_and(|program| is_browser_engine_program(program)) {
        // Above scale 1 the engine positions glyphs at fractions of a pixel
        // and turns hinting off, which leaves text soft at fractional
        // scales; this keeps fontconfig's hinting.
        result.insert(1, SWITCH.to_owned());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folders {
        root: tempfile::TempDir,
    }

    impl Folders {
        fn new() -> Self {
            let folders = Folders { root: tempfile::tempdir().unwrap() };
            for folder in ["engine-app", "bin", "plain"] {
                std::fs::create_dir_all(folders.path(folder)).unwrap();
            }
            for file in ["engine-app/app", "engine-app/icudtl.dat", "engine-app/resources.pak", "plain/tool", "plain/icudtl.dat"] {
                std::fs::write(folders.path(file), "").unwrap();
            }
            std::os::unix::fs::symlink(folders.path("engine-app/app"), folders.path("bin/app")).unwrap();
            folders
        }

        fn path(&self, name: &str) -> String {
            format!("{}/{name}", self.root.path().display())
        }
    }

    fn command(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| (*part).to_owned()).collect()
    }

    #[test]
    fn the_switch_follows_the_program() {
        let folders = Folders::new();
        let app = folders.path("engine-app/app");
        assert_eq!(
            with_browser_engine_switches(&command(&[&app, "example://new"])),
            command(&[&app, SWITCH, "example://new"])
        );
    }

    #[test]
    fn a_link_resolves_to_the_resources() {
        let folders = Folders::new();
        assert!(is_browser_engine_program(&folders.path("bin/app")));
    }

    #[test]
    fn other_programs_are_left_alone() {
        let folders = Folders::new();
        // The ICU data alone is not the engine.
        let tool = command(&[&folders.path("plain/tool"), "--flag"]);
        assert_eq!(with_browser_engine_switches(&tool), tool);

        let missing = command(&[&folders.path("plain/missing")]);
        assert_eq!(with_browser_engine_switches(&missing), missing);
        assert_eq!(with_browser_engine_switches(&[]), Vec::<String>::new());
        assert!(!is_browser_engine_program("danphe-no-such-program"));
    }
}
