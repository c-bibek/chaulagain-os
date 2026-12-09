// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! danphe-dm-helper: one login, from PAM's first question to the end of the
//! session it opens, in a process of its own outside the threaded daemon.
//! No event loop and no threads: PAM's modules and the session's fork run
//! here. Standard output carries only the replies to the daemon, one JSON
//! object per line; the session writes to standard error.
//!
//! The daemon sends "login" (service, user, whether to ask for a password,
//! VT), then each "answer", then "start" (command, environment). The helper
//! replies "question", "authenticated", "started" (pid, logind session),
//! "error" and "finished" (exit status).

mod pam;

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::io::Read;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::SeqCst};

use danphe_base::i18n::{self, tr};
use danphe_base::secret::{Secret, wipe};
use danphe_dm_wire::{Json, decode_line, encode_line};

use pam::*;

// The longest message the daemon sends.
const MAX_LINE: usize = 64 * 1024;

// How long a session may take over SIGTERM before its process group is killed.
const SESSION_STOP_SECONDS: u32 = 10;

// After authentication nobody answers; a session module's motd would hang.
static CONVERSING: AtomicBool = AtomicBool::new(true);

// The session's pid until it is reaped: unreaped, it cannot belong to anyone else.
static SESSION: AtomicI32 = AtomicI32::new(0);

// From pam_open_session to the fork, a SIGTERM waits for the session to
// exist: exiting then would leave the PAM session open.
static OPENING: AtomicBool = AtomicBool::new(false);
static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

// A PAM transaction is open: a stop lets the main flow end it, so the
// credentials it established are dropped and the transaction is closed.
static PAM_OPEN: AtomicBool = AtomicBool::new(false);
static KILLED: AtomicBool = AtomicBool::new(false);

// SIGTERM ends the session, which this process then closes, or the login
// before there is one.
extern "C" fn on_terminate(_: c_int) {
    let session = SESSION.load(SeqCst);
    if session > 0 {
        // SAFETY: kill and alarm are async-signal-safe.
        unsafe { libc::kill(session, libc::SIGTERM) };
        if !STOP_REQUESTED.load(SeqCst) {
            unsafe { libc::alarm(SESSION_STOP_SECONDS) };
        }
        STOP_REQUESTED.store(true, SeqCst);
    } else if OPENING.load(SeqCst) || PAM_OPEN.load(SeqCst) {
        STOP_REQUESTED.store(true, SeqCst);
    } else {
        // SAFETY: _exit is async-signal-safe.
        unsafe { libc::_exit(128 + libc::SIGTERM) };
    }
}

// setsid made the session its group's leader; the group goes down with it.
extern "C" fn on_stop_deadline(_: c_int) {
    let session = SESSION.load(SeqCst);
    if session > 0 {
        // SAFETY: kill is async-signal-safe.
        unsafe { libc::kill(-session, libc::SIGKILL) };
        KILLED.store(true, SeqCst);
    }
}

fn errno() -> c_int {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

// Whether a process other than `leader` is still in its process group.
// Zombies count: a killed process's main thread is one while its other
// threads still hold its files.
fn group_has_others(leader: i32) -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else { return false };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().filter(|name| name.bytes().all(|c| c.is_ascii_digit())).and_then(|n| n.parse::<i64>().ok())
        else {
            continue;
        };
        if pid <= 0 || pid == i64::from(leader) {
            continue;
        }
        let Ok(file) = std::fs::File::open(format!("/proc/{pid}/stat")) else { continue };
        let mut stat = Vec::with_capacity(511);
        if file.take(511).read_to_end(&mut stat).is_err() {
            continue;
        }
        // The name may hold spaces and parentheses; the fields after it do not.
        let Some(close) = stat.iter().rposition(|&c| c == b')') else { continue };
        let fields = String::from_utf8_lossy(&stat[close + 1..]).into_owned();
        // State, parent, process group.
        let group = fields.split_ascii_whitespace().nth(2).and_then(|group| group.parse::<i32>().ok());
        if group == Some(leader) {
            return true;
        }
    }
    false
}

fn read_byte(byte: &mut u8) -> isize {
    // SAFETY: reads one byte into a live u8.
    unsafe { libc::read(libc::STDIN_FILENO, (byte as *mut u8).cast(), 1) }
}

// The next message from the daemon; none at the end of input, for a line
// that is too long or not an object, or when a stop interrupts the wait.
fn receive() -> Option<Json> {
    // A SIGTERM taken outside read() interrupted nothing; the message is not coming.
    if STOP_REQUESTED.load(SeqCst) {
        return None;
    }
    let mut line = Secret::new();
    let mut c = 0u8;
    loop {
        let count = read_byte(&mut c);
        if count == 1 {
            if c == b'\n' {
                break;
            }
            line.push(&[c]);
            if line.len() > MAX_LINE {
                return None;
            }
            continue;
        }
        if count < 0 && errno() == libc::EINTR {
            // SIGTERM interrupted the read: the message is not coming.
            if STOP_REQUESTED.load(SeqCst) {
                return None;
            }
            continue;
        }
        break;
    }
    wipe(std::slice::from_mut(&mut c));
    if line.is_empty() {
        return None;
    }
    decode_line(line.as_bytes())
}

fn write_all(fd: c_int, bytes: &[u8]) {
    let mut written = 0;
    while written < bytes.len() {
        // SAFETY: writes from a live slice.
        let count = unsafe { libc::write(fd, bytes[written..].as_ptr().cast(), bytes.len() - written) };
        if count < 0 && errno() == libc::EINTR {
            continue;
        }
        if count <= 0 {
            break;
        }
        written += count as usize;
    }
}

fn send(message: &Json) {
    let line = encode_line(message);
    write_all(libc::STDOUT_FILENO, line.as_bytes());
}

// PAM's text is the system's; the daemon's protocol carries UTF-8.
fn text(message: *const c_char) -> String {
    if message.is_null() {
        return String::new();
    }
    // SAFETY: PAM and the C library hand out NUL-terminated strings.
    String::from_utf8_lossy(unsafe { CStr::from_ptr(message) }.to_bytes()).into_owned()
}

fn fail(authentication: bool, message: &str) {
    send(&Json::object([("type", "error".into()), ("auth", authentication.into()), ("message", message.into())]));
}

// A C string of the bytes up to the first NUL, as C takes them.
fn c_string(bytes: &[u8]) -> CString {
    let end = bytes.iter().position(|&c| c == 0).unwrap_or(bytes.len());
    CString::new(&bytes[..end]).unwrap_or_default()
}

fn joined(name: &[u8], value: &[u8]) -> CString {
    let mut bytes = name.to_vec();
    bytes.extend_from_slice(value);
    c_string(&bytes)
}

// A copy of the bytes up to the first NUL that PAM frees with free().
fn duplicate(bytes: &[u8]) -> *mut c_char {
    let length = bytes.iter().position(|&c| c == 0).unwrap_or(bytes.len());
    // SAFETY: a new allocation of length + 1 bytes, filled before use.
    unsafe {
        let copy = libc::malloc(length + 1).cast::<u8>();
        if !copy.is_null() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), copy, length);
            *copy.add(length) = 0;
        }
        copy.cast()
    }
}

// Wipes and frees the responses so far, and the array.
fn free_responses(responses: *mut pam_response, count: c_int) {
    // SAFETY: the array has `count` entries from calloc; each response is
    // NUL-terminated or null.
    unsafe {
        for i in 0..count as usize {
            let response = (*responses.add(i)).resp;
            if !response.is_null() {
                let length = libc::strlen(response);
                wipe(std::slice::from_raw_parts_mut(response.cast::<u8>(), length));
                libc::free(response.cast());
            }
        }
        libc::free(responses.cast());
    }
}

// Every PAM message goes to the daemon, for the login screen, and waits for
// its answer.
extern "C" fn converse(
    count: c_int,
    messages: *mut *const pam_message,
    result: *mut *mut pam_response,
    _: *mut c_void,
) -> c_int {
    if count <= 0 || count > PAM_MAX_NUM_MSG {
        return PAM_CONV_ERR;
    }
    // SAFETY: a zeroed array PAM takes over and frees.
    let responses = unsafe { libc::calloc(count as usize, size_of::<pam_response>()) }.cast::<pam_response>();
    if responses.is_null() {
        return PAM_BUF_ERR;
    }

    for i in 0..count as usize {
        // SAFETY: PAM passes `count` valid messages.
        let message = unsafe { &**messages.add(i) };
        let kind = message.msg_style;
        let prompt = kind == PAM_PROMPT_ECHO_OFF || kind == PAM_PROMPT_ECHO_ON;
        if !CONVERSING.load(SeqCst) {
            if prompt {
                free_responses(responses, count);
                return PAM_CONV_ERR;
            }
            let mut line = b"PAM: ".to_vec();
            if message.msg.is_null() {
                line.extend_from_slice(b"(null)");
            } else {
                // SAFETY: NUL-terminated, from PAM.
                line.extend_from_slice(unsafe { CStr::from_ptr(message.msg) }.to_bytes());
            }
            line.push(b'\n');
            write_all(libc::STDERR_FILENO, &line);
            continue;
        }

        let style = match kind {
            PAM_PROMPT_ECHO_OFF => "secret",
            PAM_PROMPT_ECHO_ON => "visible",
            PAM_ERROR_MSG => "error",
            PAM_TEXT_INFO => "info",
            _ => {
                free_responses(responses, count);
                return PAM_CONV_ERR;
            }
        };
        send(&Json::object([
            ("type", "question".into()),
            ("style", style.into()),
            ("text", text(message.msg).as_str().into()),
        ]));

        // Wiped when it goes, the password with it.
        let answer = match receive() {
            Some(answer) if answer.get("type").to_bytes() == b"answer" => answer,
            _ => {
                free_responses(responses, count);
                return PAM_CONV_ERR;
            }
        };
        if prompt {
            let copy = duplicate(answer.get("response").to_bytes());
            if copy.is_null() {
                free_responses(responses, count);
                return PAM_BUF_ERR;
            }
            // SAFETY: within the array.
            unsafe { (*responses.add(i)).resp = copy };
        }
    }

    // SAFETY: PAM's out pointer.
    unsafe { *result = responses };
    PAM_SUCCESS
}

struct Account {
    name: Vec<u8>,
    home: Vec<u8>,
    shell: Vec<u8>,
    uid: libc::uid_t,
    gid: libc::gid_t,
}

fn account(handle: *mut pam_handle_t) -> Option<Account> {
    // PAM_USER, since a module may have changed it.
    let mut item: *const c_void = null();
    // SAFETY: a live handle and out pointer.
    if unsafe { pam_get_item(handle, PAM_USER, &mut item) } != PAM_SUCCESS || item.is_null() {
        return None;
    }
    // SAFETY: PAM_USER is a C string; the entry is copied before the next lookup.
    unsafe {
        let entry = libc::getpwnam(item.cast());
        if entry.is_null() {
            return None;
        }
        let bytes = |pointer: *const c_char| {
            if pointer.is_null() { Vec::new() } else { CStr::from_ptr(pointer).to_bytes().to_vec() }
        };
        Some(Account {
            name: bytes((*entry).pw_name),
            home: bytes((*entry).pw_dir),
            shell: bytes((*entry).pw_shell),
            uid: (*entry).pw_uid,
            gid: (*entry).pw_gid,
        })
    }
}

fn strings(array: &Json) -> Vec<Vec<u8>> {
    array.as_array().iter().map(|value| value.to_bytes().to_vec()).collect()
}

fn pam_text(handle: *mut pam_handle_t, status: c_int) -> String {
    // SAFETY: pam_strerror takes any status, with or without a handle.
    text(unsafe { pam_strerror(handle, status) })
}

fn put_environment(handle: *mut pam_handle_t, variable: &CString) {
    // SAFETY: a live handle; PAM copies the string.
    unsafe { pam_putenv(handle, variable.as_ptr()) };
}

fn run() -> i32 {
    let login = match receive() {
        Some(login) if login.get("type").to_bytes() == b"login" => login,
        _ => {
            fail(false, &tr("Expected a login request"));
            return 1;
        }
    };

    let service = login.get("service").to_bytes().to_vec();
    let user = login.get("user").to_bytes().to_vec();
    let authenticate = login.get("authenticate").to_bool();
    let vt = login.get("vt").to_int() as i32;
    if service.is_empty() || user.is_empty() || vt <= 0 {
        fail(false, &tr("Incomplete login request"));
        return 1;
    }

    // The login screen's own login has nobody to answer its PAM messages either.
    CONVERSING.store(authenticate, SeqCst);

    let conversation = pam_conv { conv: Some(converse), appdata_ptr: null_mut() };
    let mut handle: *mut pam_handle_t = null_mut();
    let (service, user) = (c_string(&service), c_string(&user));
    // SAFETY: valid strings and conversation; PAM fills the handle.
    let mut status = unsafe { pam_start(service.as_ptr(), user.as_ptr(), &conversation, &mut handle) };
    if status != PAM_SUCCESS {
        fail(false, &pam_text(handle, status));
        return 1;
    }

    PAM_OPEN.store(true, SeqCst);
    let finish = |result: c_int| {
        PAM_OPEN.store(false, SeqCst);
        // SAFETY: the handle from pam_start, ended once.
        unsafe { pam_end(handle, result) };
        1
    };

    // SAFETY: the calls below take the live handle from pam_start.
    unsafe {
        if authenticate {
            status = pam_authenticate(handle, 0);
            if status != PAM_SUCCESS {
                fail(true, &pam_text(handle, status));
                return finish(status);
            }
        }

        status = pam_acct_mgmt(handle, 0);
        if status == PAM_NEW_AUTHTOK_REQD {
            status = pam_chauthtok(handle, PAM_CHANGE_EXPIRED_AUTHTOK);
        }
        if status != PAM_SUCCESS {
            fail(true, &pam_text(handle, status));
            return finish(status);
        }

        status = pam_setcred(handle, PAM_ESTABLISH_CRED);
        if status != PAM_SUCCESS {
            fail(false, &pam_text(handle, status));
            return finish(status);
        }
    }

    CONVERSING.store(false, SeqCst);
    send(&Json::object([("type", "authenticated".into())]));

    let request = match receive() {
        Some(request) if request.get("type").to_bytes() == b"start" => request,
        _ => {
            // SAFETY: as above.
            unsafe {
                pam_setcred(handle, PAM_DELETE_CRED);
                PAM_OPEN.store(false, SeqCst);
                pam_end(handle, PAM_SUCCESS);
            }
            return 0;
        }
    };

    let command = strings(request.get("cmd"));
    let owner = account(handle);
    let Some(owner) = owner.filter(|_| !command.is_empty()) else {
        fail(false, &tr("No command or no account to start"));
        // SAFETY: as above.
        unsafe { pam_setcred(handle, PAM_DELETE_CRED) };
        return finish(PAM_SESSION_ERR);
    };

    // pam_systemd takes the seat, VT, type and class from here.
    let tty = CString::new(format!("tty{vt}")).unwrap_or_default();
    // SAFETY: PAM copies the item.
    unsafe { pam_set_item(handle, PAM_TTY, tty.as_ptr().cast()) };
    for variable in strings(request.get("env")) {
        put_environment(handle, &c_string(&variable));
    }
    put_environment(handle, &joined(b"HOME=", &owner.home));
    put_environment(handle, &joined(b"USER=", &owner.name));
    put_environment(handle, &joined(b"LOGNAME=", &owner.name));
    // The session wrapper picks the login shell from it.
    put_environment(handle, &joined(b"SHELL=", &owner.shell));
    // SAFETY: a live handle and a C string.
    if unsafe { pam_getenv(handle, c"PATH".as_ptr()) }.is_null() {
        put_environment(handle, &CString::from(c"PATH=/usr/local/bin:/usr/bin:/bin"));
    }

    OPENING.store(true, SeqCst);
    // SAFETY: as above.
    status = unsafe { pam_open_session(handle, 0) };
    if status != PAM_SUCCESS {
        fail(false, &pam_text(handle, status));
        // SAFETY: as above.
        unsafe { pam_setcred(handle, PAM_DELETE_CRED) };
        return finish(status);
    }

    // SAFETY: as above; the session id is copied at once.
    let session_id = text(unsafe { pam_getenv(handle, c"XDG_SESSION_ID".as_ptr()) });
    let environment = unsafe { pam_getenvlist(handle) };

    // Everything the child needs, made before it exists.
    let arguments: Vec<CString> = command.iter().map(|argument| c_string(argument)).collect();
    let mut argv: Vec<*const c_char> = arguments.iter().map(|argument| argument.as_ptr()).collect();
    argv.push(null());
    let name = c_string(&owner.name);
    let home = c_string(&owner.home);

    // Out of the OOM killer's way, inherited by the session and everything
    // it starts; this process's end ends the session too. The session puts
    // its applications back to 0. Not -1000: a runaway session process must
    // remain the kernel's last resort. Written as root, it is also the floor
    // no descendant can go below.
    // SAFETY: plain system calls on our own descriptor.
    unsafe {
        let protection = libc::open(c"/proc/self/oom_score_adj".as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
        if protection >= 0 {
            if libc::write(protection, b"-900".as_ptr().cast(), 4) != 4 {
                libc::perror(c"oom_score_adj".as_ptr());
            }
            libc::close(protection);
        }
    }

    // The session runs in a child; this process stays to close the PAM session.
    // SAFETY: the process has a single thread; the child only makes system
    // calls with what was made above, then execs or exits.
    let child = unsafe { libc::fork() };
    if child == 0 {
        unsafe {
            libc::setsid();
            let null_device = libc::open(c"/dev/null".as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC);
            if null_device >= 0 {
                libc::dup2(null_device, libc::STDIN_FILENO);
            }
            libc::dup2(libc::STDERR_FILENO, libc::STDOUT_FILENO);

            // Not the session's: descriptors PAM modules left open, the
            // ignored SIGPIPE, the stop handlers.
            libc::syscall(libc::SYS_close_range, 3 as libc::c_uint, !0 as libc::c_uint, 0 as libc::c_uint);
            libc::signal(libc::SIGPIPE, libc::SIG_DFL);
            libc::signal(libc::SIGTERM, libc::SIG_DFL);
            libc::signal(libc::SIGALRM, libc::SIG_DFL);

            if libc::initgroups(name.as_ptr(), owner.gid) != 0
                || libc::setgid(owner.gid) != 0
                || libc::setuid(owner.uid) != 0
            {
                libc::_exit(127);
            }
            // setuid resets it.
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            if libc::chdir(home.as_ptr()) != 0 && libc::chdir(c"/".as_ptr()) != 0 {
                libc::_exit(127);
            }

            libc::execve(argv[0], argv.as_ptr(), environment.cast::<*const c_char>().cast_const());
            libc::_exit(127);
        }
    }
    let fork_error = errno();

    // The child took its copy across execve; this side is done with it.
    // SAFETY: pam_getenvlist's array and strings, from malloc, freed once.
    unsafe {
        if !environment.is_null() {
            let mut variable = environment;
            while !(*variable).is_null() {
                libc::free((*variable).cast());
                variable = variable.add(1);
            }
            libc::free(environment.cast());
        }
    }

    if child < 0 {
        // SAFETY: strerror's text is copied at once.
        fail(false, &text(unsafe { libc::strerror(fork_error) }));
        unsafe {
            pam_close_session(handle, 0);
            pam_setcred(handle, PAM_DELETE_CRED);
        }
        return finish(PAM_SESSION_ERR);
    }

    SESSION.store(child, SeqCst);
    OPENING.store(false, SeqCst);
    if STOP_REQUESTED.load(SeqCst) {
        STOP_REQUESTED.store(false, SeqCst);
        // SAFETY: raises the signal whose handler is installed above.
        unsafe { libc::raise(libc::SIGTERM) };
    }

    send(&Json::object([
        ("type", "started".into()),
        ("pid", i64::from(child).into()),
        ("session", session_id.as_str().into()),
    ]));

    // SAFETY: waits for our own child; the structures are ours.
    unsafe {
        // Not reaped yet, so the deadline can still only hit the session's group.
        let mut exited: libc::siginfo_t = zeroed();
        while libc::waitid(libc::P_PID, child as libc::id_t, &mut exited, libc::WEXITED | libc::WNOWAIT) < 0
            && errno() == libc::EINTR
        {}

        // The session is over; closing it is not to be cut short.
        libc::signal(libc::SIGTERM, libc::SIG_IGN);
        libc::alarm(0);
    }

    // The killed leader can exit before the rest of its group, whose
    // compositor still holds the Wayland socket's lock the next login needs.
    let mut waited = 0;
    while KILLED.load(SeqCst) && waited < 5000 && group_has_others(child) {
        // SAFETY: a plain sleep.
        unsafe { libc::usleep(20 * 1000) };
        waited += 20;
    }

    SESSION.store(0, SeqCst);
    let mut wait: c_int = 0;
    // SAFETY: reaps our own child.
    while unsafe { libc::waitpid(child, &mut wait, 0) } < 0 && errno() == libc::EINTR {}

    // Closing the PAM session needs root.
    // SAFETY: as above.
    unsafe {
        pam_close_session(handle, 0);
        pam_setcred(handle, PAM_DELETE_CRED);
        PAM_OPEN.store(false, SeqCst);
        pam_end(handle, PAM_SUCCESS);
    }

    let exit_status = if libc::WIFEXITED(wait) {
        libc::WEXITSTATUS(wait)
    } else {
        128 + if libc::WIFSIGNALED(wait) { libc::WTERMSIG(wait) } else { 0 }
    };
    send(&Json::object([("type", "finished".into()), ("status", exit_status.into())]));
    0
}

fn main() {
    // SAFETY: called before anything else runs.
    unsafe {
        libc::setlocale(libc::LC_ALL, c"".as_ptr());
        libc::setlocale(libc::LC_NUMERIC, c"C".as_ptr());
    }
    i18n::set_domain("danphe-dm");

    // SAFETY: signal setup on the only thread; the handlers only touch
    // atomics and make async-signal-safe calls.
    unsafe {
        // The daemon's signalfd mask may be inherited; without this SIGTERM never lands.
        let mut none: libc::sigset_t = zeroed();
        libc::sigemptyset(&mut none);
        libc::sigprocmask(libc::SIG_SETMASK, &none, null_mut());

        // No SA_RESTART: a stop interrupts the wait for the daemon's message.
        let mut action: libc::sigaction = zeroed();
        action.sa_sigaction = on_terminate as extern "C" fn(c_int) as libc::sighandler_t;
        libc::sigemptyset(&mut action.sa_mask);
        libc::sigaction(libc::SIGTERM, &action, null_mut());
        action.sa_sigaction = on_stop_deadline as extern "C" fn(c_int) as libc::sighandler_t;
        libc::sigaction(libc::SIGALRM, &action, null_mut());

        // The daemon's death ends the login like its SIGTERM; no password goes to a core file.
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
        libc::prctl(libc::PR_SET_DUMPABLE, 0);
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }

    std::process::exit(run());
}
