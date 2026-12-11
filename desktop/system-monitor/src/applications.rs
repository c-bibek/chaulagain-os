// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Matching a running process or window to its installed desktop entry.

use std::sync::Arc;

use danphe_base::application_bundle;
use danphe_base::application_registry::ApplicationRegistry;
use danphe_base::desktop_entry::{CURRENT_DESKTOPS, DesktopEntry};
use danphe_base::paths;
use danphe_system_monitor_engine::{ApplicationLookup, DesktopApplication};

// Interop folder name inside .app bundles (<name>.app/Contents/MacOS/<exe>).
const BUNDLE_BINARY_FOLDER: &str = "MacOS";

fn normalized(value: &str) -> String {
    value.trim_matches([' ', '\t', '\r', '\n']).to_lowercase()
}

fn starts_with_word(value: &str, prefix: &str) -> bool {
    if prefix.is_empty() || !value.starts_with(prefix) {
        return false;
    }
    if value.len() == prefix.len() {
        return true;
    }
    matches!(value.as_bytes()[prefix.len()], b'-' | b'.' | b'_' | b' ')
}

fn complete_base_name(path: &str) -> String {
    let name = paths::file_name(path);
    match name.rfind('.') {
        Some(dot) => name[..dot].to_owned(),
        None => name.to_owned(),
    }
}

fn is_script(name: &str) -> bool {
    let Some(dot) = name.rfind('.') else { return false };
    matches!(&name[dot + 1..], "py" | "pl" | "rb" | "sh" | "js" | "lua" | "tcl")
}

/// The enclosing .app bundle when `program` is its `<bundle>/Contents/MacOS/<exe>`.
pub fn bundle_of_program(program: &str) -> String {
    if program.is_empty() || program.ends_with('/') {
        return String::new();
    }
    let normalized = paths::absolute_normal(program);
    let binary_dir = paths::parent_path(&normalized);
    let contents_dir = paths::parent_path(binary_dir);
    if paths::file_name(binary_dir) != BUNDLE_BINARY_FOLDER || paths::file_name(contents_dir) != "Contents" {
        return String::new();
    }
    application_bundle::bundle_path(paths::parent_path(contents_dir))
}

/// Resolves a window or process to the best matching desktop entry in `registry`.
pub fn resolve_window(
    registry: &ApplicationRegistry,
    app_id: &str,
    window_class: &str,
    executable_path: &str,
    executable_name: &str,
) -> Option<Arc<DesktopEntry>> {
    let bundle_path = bundle_of_program(executable_path);
    if !bundle_path.is_empty() {
        return registry.by_path(&bundle_path);
    }

    let wanted_app_id = normalized(app_id);
    let wanted_class = normalized(window_class);
    let wanted_executable = normalized(executable_path);
    let wanted_name = normalized(executable_name);
    let wanted_path: Vec<&str> = wanted_executable.split('/').filter(|part| !part.is_empty()).collect();
    let wanted_script = is_script(&wanted_name);
    let wanted_script_name = if wanted_script { complete_base_name(&wanted_name) } else { String::new() };

    let preference = |entry: &DesktopEntry| -> i32 {
        if entry.should_show_on(CURRENT_DESKTOPS) { 2 } else if entry.no_display { 0 } else { 1 }
    };

    let mut best: Option<Arc<DesktopEntry>> = None;
    let mut best_score = 0;
    let mut best_preference = 0;
    for entry in registry.entries() {
        if entry.hidden || entry.bundle {
            continue;
        }
        let command = entry.command();
        let first_argument = command.first().map(String::as_str).unwrap_or("");
        let id = normalized(&entry.id);
        let startup_class = normalized(&entry.startup_wm_class);
        let program = normalized(first_argument);
        let program_name = normalized(paths::file_name(first_argument));
        let icon = normalized(&entry.icon);
        let name = normalized(&entry.name);
        let entry_file_name = normalized(&complete_base_name(&entry.path));

        let match_process = !entry.terminal;
        let executable = if match_process { wanted_executable.as_str() } else { "" };
        let process_name = if match_process { wanted_name.as_str() } else { "" };
        let script_name = if match_process { wanted_script_name.as_str() } else { "" };

        let mut score = 0;
        let mut consider = |matches: bool, value: i32| {
            if matches {
                score = score.max(value);
            }
        };
        consider(!wanted_app_id.is_empty() && id == wanted_app_id, 100);
        consider(!wanted_class.is_empty() && id == wanted_class, 90);
        consider(!wanted_class.is_empty() && startup_class == wanted_class, 95);
        consider(!wanted_app_id.is_empty() && startup_class == wanted_app_id, 95);
        consider(!executable.is_empty() && program == executable, 85);
        consider(!process_name.is_empty() && program_name == process_name, 80);
        consider(!script_name.is_empty() && program_name == script_name, 80);
        consider(!executable.is_empty() && entry_file_name == executable, 75);
        consider(!process_name.is_empty() && entry_file_name == process_name, 75);
        consider(!executable.is_empty() && icon == executable, 75);
        consider(!process_name.is_empty() && icon == process_name, 75);
        consider(starts_with_word(&startup_class, &wanted_app_id), 70);
        consider(starts_with_word(&startup_class, &wanted_class), 70);
        consider(starts_with_word(&id, &wanted_class), 60);
        consider(starts_with_word(&entry_file_name, &wanted_class), 60);
        consider(starts_with_word(&program, &wanted_class), 55);
        consider(starts_with_word(&icon, &wanted_class), 55);
        consider(starts_with_word(&name, &wanted_class), 50);
        consider(
            match_process
                && !wanted_script
                && !program_name.is_empty()
                && wanted_path.iter().any(|&part| part == program_name),
            45,
        );

        if score == 0 || score < best_score {
            continue;
        }
        let entry_preference = preference(&entry);
        if score > best_score || entry_preference > best_preference {
            best = Some(entry);
            best_score = score;
            best_preference = entry_preference;
        }
    }
    best
}

fn to_desktop_application(entry: &DesktopEntry) -> DesktopApplication {
    DesktopApplication {
        id: entry.id.clone(),
        name: entry.name.clone(),
        icon: entry.icon.clone(),
        no_display: entry.no_display,
        hidden: entry.hidden,
    }
}

pub fn lookup(registry: ApplicationRegistry) -> ApplicationLookup {
    let resolve_registry = registry.clone();
    let by_id_registry = registry;
    ApplicationLookup {
        resolve: Some(Box::new(move |name: &str, program: &str| {
            resolve_window(&resolve_registry, name, "", program, name).map(|entry| to_desktop_application(&entry))
        })),
        by_id: Some(Box::new(move |id: &str| {
            by_id_registry.by_id(id).map(|entry| to_desktop_application(&entry))
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use danphe_base::EventLoop;
    use danphe_base::file::TemporaryDirectory;
    use std::time::Duration;

    fn loaded_registry(setup: impl FnOnce(&std::path::Path, &std::path::Path)) -> (TemporaryDirectory, ApplicationRegistry) {
        let dir = TemporaryDirectory::new(std::env::temp_dir(), "sysmon-apps-").unwrap();
        let apps = dir.path().join("applications");
        let bundles = dir.path().join("bundles");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::create_dir_all(&bundles).unwrap();
        setup(&apps, &bundles);

        let registry = ApplicationRegistry::new(
            vec![apps.to_str().unwrap().to_owned()],
            vec![bundles.to_str().unwrap().to_owned()],
        );
        let loop_ = EventLoop::new().unwrap();
        loop_.spawn_local(registry.run(None));
        let stop = loop_.clone();
        let check = registry.clone();
        let poll = loop_.start_timer(Duration::from_millis(5), true, move || {
            if !check.is_loading() {
                stop.quit(0);
            }
        });
        let timeout_loop = loop_.clone();
        let timeout = loop_.start_timer(Duration::from_secs(3), false, move || timeout_loop.quit(1));
        loop_.run();
        loop_.stop_timer(poll);
        loop_.stop_timer(timeout);
        (dir, registry)
    }

    #[test]
    fn bundle_path_recognizes_standard_bundle_binary() {
        assert_eq!(
            bundle_of_program("/Applications/Foo.app/Contents/MacOS/foo"),
            "/Applications/Foo.app"
        );
        assert_eq!(bundle_of_program("/usr/bin/foo"), "");
        assert_eq!(bundle_of_program(""), "");
    }

    #[test]
    fn resolve_window_matches_id_wm_class_binary_script_and_bundle() {
        let (dir, registry) = loaded_registry(|apps, bundles| {
            std::fs::write(
                apps.join("org.example.Editor.desktop"),
                "[Desktop Entry]\nType=Application\nName=Example Editor\nExec=/usr/bin/exedit %f\nStartupWMClass=ExEdit\nIcon=exedit-icon\n",
            )
            .unwrap();
            std::fs::write(
                apps.join("script-tool.desktop"),
                "[Desktop Entry]\nType=Application\nName=Script Tool\nExec=myscript --run\n",
            )
            .unwrap();
            std::fs::write(
                apps.join("term-tool.desktop"),
                "[Desktop Entry]\nType=Application\nName=Terminal Tool\nExec=/usr/bin/python3\nTerminal=true\n",
            )
            .unwrap();
            let bundle_contents = bundles.join("BundleApp.app/Contents");
            std::fs::create_dir_all(bundle_contents.join("MacOS")).unwrap();
            std::fs::write(
                bundle_contents.join("Info.plist"),
                "<plist><dict><key>CFBundleName</key><string>BundleApp</string><key>CFBundleExecutable</key><string>bundleapp</string></dict></plist>",
            )
            .unwrap();
        });

        let by_id = resolve_window(&registry, "org.example.Editor", "", "", "").unwrap();
        assert_eq!(by_id.name, "Example Editor");

        let by_wm = resolve_window(&registry, "", "ExEdit", "", "").unwrap();
        assert_eq!(by_wm.id, "org.example.Editor");

        let by_script = resolve_window(&registry, "", "", "/usr/local/bin/myscript.py", "myscript.py").unwrap();
        assert_eq!(by_script.name, "Script Tool");

        // Terminal=true entries must not swallow generic interpreters when resolving a process.
        assert!(resolve_window(&registry, "", "", "/usr/bin/python3", "python3").is_none());

        let bundle_exe = dir.path().join("bundles/BundleApp.app/Contents/MacOS/bundleapp");
        let by_bundle = resolve_window(&registry, "", "", bundle_exe.to_str().unwrap(), "bundleapp").unwrap();
        assert_eq!(by_bundle.name, "BundleApp");
    }
}
