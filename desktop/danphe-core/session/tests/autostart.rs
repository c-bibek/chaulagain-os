// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Which autostart entries start.

mod support;

use std::os::unix::fs::PermissionsExt;

use danphe_session::autostart::{autostart_entries, is_started_by_session};

fn entry(folder: &str, name: &str, values: &str) {
    support::write_file(format!("{folder}/{name}.desktop"), &format!("[Desktop Entry]\nType=Application\n{values}"));
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|item| (*item).to_owned()).collect()
}

fn root() -> (tempfile::TempDir, String) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_str().unwrap().to_owned();
    (root, path)
}

#[test]
fn overrides() {
    let (_root, root) = root();
    let user = format!("{root}/user");
    let system = format!("{root}/system");
    entry(&system, "bridge", "Exec=bridge\n");
    entry(&user, "bridge", "Hidden=true\n");
    entry(&system, "switched-off", "Exec=switched-off\n");
    entry(&user, "switched-off", "Exec=switched-off\nX-GNOME-Autostart-enabled=false\n");
    entry(&system, "duplicate", "Exec=old\n");
    entry(&user, "duplicate", "Exec=new\n");
    entry(&system, "filtered", "Exec=wrong-fallback\n");
    entry(&user, "filtered", "Exec=other\nOnlyShowIn=Other;\n");
    assert_eq!(autostart_entries(&[user, system.clone(), system], &strings(&["Danphe"])), ["new"]);
}

#[test]
fn filtering() {
    let (_root, root) = root();
    entry(&root, "allowed", "Exec=allowed\nOnlyShowIn=Other;Danphe;\n");
    entry(&root, "excluded", "Exec=excluded\nNotShowIn=Danphe;\n");
    entry(&root, "other", "Exec=other\nOnlyShowIn=Other;\n");
    entry(&root, "hidden", "Exec=hidden\nHidden=true\n");
    entry(&root, "menu-hidden", "Exec=menu-hidden\nNoDisplay=true\n");
    entry(&root, "visible", "Exec=visible\nHidden=false\n");
    entry(&root, "disabled", "Exec=disabled\nX-GNOME-Autostart-enabled=false\n");
    entry(&root, "enabled", "Exec=enabled\nX-GNOME-Autostart-enabled=true\n");
    let folders = strings(&[&root]);
    assert_eq!(autostart_entries(&folders, &strings(&["Danphe"])), ["allowed", "enabled", "menu-hidden", "visible"]);
    assert!(autostart_entries(&folders, &strings(&["Another", "Other"])).contains(&"other".to_owned()));
}

#[test]
fn try_exec() {
    let (_root, root) = root();
    let program = format!("{root}/executable");
    support::write_file(&program, "");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o600)).unwrap();
    entry(&root, "absolute", &format!("Exec=absolute\nTryExec={program}\n"));
    entry(&root, "missing", "Exec=missing\nTryExec=danphe-nonexistent-test-program\n");
    entry(&root, "relative", "Exec=relative\nTryExec=./executable\n");
    let folders = strings(&[&root]);
    assert!(autostart_entries(&folders, &strings(&["Danphe"])).is_empty());
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(autostart_entries(&folders, &strings(&["Danphe"])), ["absolute"]);
    entry(&root, "path", "Exec=path\nTryExec=sh\n");
    assert!(autostart_entries(&folders, &strings(&["Danphe"])).contains(&"path".to_owned()));
}

#[test]
fn session_programs() {
    assert!(is_started_by_session("danphe-polkit-agent"));
    assert!(is_started_by_session("danphe-services"));
    assert!(!is_started_by_session("danphe-calendar-reminders"));
}

#[test]
fn groups_comments_and_spaces() {
    let (_root, root) = root();
    support::write_file(
        format!("{root}/a.desktop"),
        "[Other]\nExec=wrong\n[Desktop Entry]\n# Exec=commented\n  Type = Application \nExec =  spaced  \n[Desktop Action x]\nExec=action\n",
    );
    support::write_file(format!("{root}/b.desktop"), "[Desktop Entry]\nType=Application\nExec=   \n");
    support::write_file(format!("{root}/c.desktop"), "[Desktop Entry]\nType=Link\nExec=link\n");
    support::write_file(format!("{root}/d.txt"), "[Desktop Entry]\nType=Application\nExec=text\n");
    std::fs::create_dir(format!("{root}/e.desktop")).unwrap();
    assert_eq!(autostart_entries(&strings(&[&root]), &strings(&["Danphe"])), ["spaced"]);
}
