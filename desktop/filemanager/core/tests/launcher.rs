// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Starting programs: what they inherit, and which launchers run unasked.

mod common;

use std::os::unix::fs::symlink;
use std::path::Path;

use danphe_base::file::write_atomically;
use danphe_base::process::Process;
use danphe_filemanager_core::launcher;

fn target(link: &str) -> String {
    std::fs::read_link(link).map(|target| target.to_string_lossy().into_owned()).unwrap_or_default()
}

// Whether the program's descriptors include the socket this process holds at fd.
fn child_holds(pid: i32, fd: i32) -> bool {
    let socket = target(&format!("/proc/self/fd/{fd}"));
    let Ok(entries) = std::fs::read_dir(format!("/proc/{pid}/fd")) else { return false };
    entries.flatten().any(|entry| target(&entry.path().to_string_lossy()) == socket)
}

fn spawned_child_holds(fd: i32) -> bool {
    // posix_spawn returns once the program is executed, so its descriptors are final.
    let pid = Process::start_detached("sleep", &["30"], "", &[]);
    assert!(pid > 0);
    if pid <= 0 {
        return false;
    }
    let holds = child_holds(pid, fd);
    // SAFETY: ends the program started above.
    unsafe {
        libc::kill(pid, libc::SIGKILL);
    }
    holds
}

#[test]
fn handed_descriptor_stays_out_of_children() {
    let mut pair = [0i32; 2];
    // SAFETY: a socket pair into a buffer of two.
    assert_eq!(unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, pair.as_mut_ptr()) }, 0);

    // As the session hands it over: inheritable.
    assert!(spawned_child_holds(pair[0]));

    assert!(launcher::keep_from_children(pair[0]));
    assert!(!spawned_child_holds(pair[0]));
    assert!(!launcher::keep_from_children(-1));

    // SAFETY: closes the two descriptors made above.
    unsafe {
        libc::close(pair[0]);
        libc::close(pair[1]);
    }
}

// The Applications folder holds links to the installed entries: they open
// as the entries do, unlike someone's own launcher or a link to one.
#[test]
fn a_link_to_an_installed_entry_is_trusted() {
    let installed = std::fs::read_dir("/usr/share/applications").ok().and_then(|entries| {
        entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "desktop") && path.is_file())
            .min()
    });
    let Some(installed) = installed else {
        eprintln!("skipped: no desktop entry is installed here");
        return;
    };
    let installed = installed.to_string_lossy().into_owned();
    // Launchers are told by their type, which needs the system's MIME data.
    if !danphe_base::mime_database::inherits(&danphe_base::mime_database::type_for_file(&installed), "application/x-desktop") {
        eprintln!("skipped: no MIME data to tell a launcher by");
        return;
    }

    let folder = common::Directory::new();
    let link = folder.file_path("application.desktop");
    symlink(&installed, &link).unwrap();
    assert!(launcher::is_trusted(&installed));
    assert!(launcher::is_trusted(&link));

    let own = folder.file_path("own.desktop");
    write_atomically(Path::new(&own), "[Desktop Entry]\nType=Application\nName=Own\nExec=true\n").unwrap();
    symlink(&own, folder.file_path("to-own.desktop")).unwrap();
    assert!(!launcher::is_trusted(&own));
    assert!(!launcher::is_trusted(&folder.file_path("to-own.desktop")));
}
