// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! org.freedesktop.PolicyKit1.AuthenticationAgent for the session: one
//! dialog at a time, answered through polkit's helper.
//!
//! The bus calls arrive on the bus connection's own thread; each is handed
//! to the program's event loop, where the dialogs and the conversations
//! live, and answered when the request is done there.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};

use danphe_base::secret::Secret;
use danphe_base::EventLoop;
use futures_lite::StreamExt;
use zbus::message::Header;
use zbus::names::ErrorName;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::DBusError;

use crate::auth_session::AuthSession;
use crate::dialog::Dialog;

const LOGIN1_SERVICE: &str = "org.freedesktop.login1";
const POLKIT_SERVICE: &str = "org.freedesktop.PolicyKit1";
const CANCELLED_ERROR: &str = "org.freedesktop.PolicyKit1.Error.Cancelled";
const FAILED_ERROR: &str = "org.freedesktop.PolicyKit1.Error.Failed";
const MAX_TRIES: u32 = 3;

/// How a request ends, as polkit hears it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The conversation ran its course; polkit knows whether it succeeded.
    Completed,
    /// The person cancelled the dialog.
    Dismissed,
    /// polkit or its restart took the request back.
    Withdrawn,
}

/// A call's error answer: a D-Bus error name and its message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentError {
    name: &'static str,
    message: String,
}

impl AgentError {
    fn cancelled(message: &str) -> Self {
        AgentError { name: CANCELLED_ERROR, message: message.into() }
    }

    fn failed(message: &str) -> Self {
        AgentError { name: FAILED_ERROR, message: message.into() }
    }
}

impl DBusError for AgentError {
    fn create_reply(&self, call: &Header<'_>) -> zbus::Result<zbus::Message> {
        zbus::Message::error(call, self.name())?.build(&(self.message.as_str(),))
    }

    fn name(&self) -> ErrorName<'_> {
        ErrorName::from_static_str_unchecked(self.name)
    }

    fn description(&self) -> Option<&str> {
        Some(&self.message)
    }
}

fn answer(outcome: Outcome) -> Result<(), AgentError> {
    match outcome {
        Outcome::Completed => Ok(()),
        Outcome::Dismissed => Err(AgentError::cancelled("The authentication dialog was dismissed")),
        Outcome::Withdrawn => Err(AgentError::cancelled("The request was cancelled")),
    }
}

/// The dialog's own placeholder stands in for the plain password prompt.
pub fn prompt_label(prompt: &str) -> String {
    // ASCII white space, vertical tab included.
    let space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r');
    let mut label = prompt.trim_matches(space);
    loop {
        if let Some(rest) = label.strip_suffix(':') {
            label = rest;
        } else if let Some(rest) = label.strip_suffix('\u{FF1A}') {
            label = rest;
        } else {
            break;
        }
    }
    let label = label.trim_matches(space);
    if label.eq_ignore_ascii_case("Password") {
        return String::new();
    }
    label.to_owned()
}

/// The language the agent registers in: the messages locale's name, as
/// Danphe names locales, in UTF-8.
pub fn registration_locale() -> String {
    // SAFETY: newlocale reads the environment; nl_langinfo_l's answer is
    // copied before the locale is freed.
    let name = unsafe {
        let locale = libc::newlocale(libc::LC_MESSAGES_MASK, c"".as_ptr(), std::ptr::null_mut());
        if locale.is_null() {
            "C".to_owned()
        } else {
            // _NL_LOCALE_NAME(LC_MESSAGES): the category's name item.
            let item = (libc::LC_MESSAGES << 16) | 0xffff;
            let text = libc::nl_langinfo_l(item as libc::nl_item, locale);
            let name = if text.is_null() || *text == 0 {
                "C".to_owned()
            } else {
                std::ffi::CStr::from_ptr(text).to_string_lossy().into_owned()
            };
            libc::freelocale(locale);
            name
        }
    };
    format!("{}.UTF-8", danphe_ui::text::locale_name(&name))
}

// The text of a call's error, as the bus said it.
fn error_message(error: &zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(_, Some(message), _) => message.clone(),
        zbus::Error::MethodError(name, None, _) => name.to_string(),
        zbus::Error::FDO(error) => match error.as_ref() {
            zbus::fdo::Error::ZBus(error) => error_message(error),
            other => other.description().unwrap_or_default().to_owned(),
        },
        other => other.to_string(),
    }
}

type Answer = async_channel::Sender<Result<(), AgentError>>;

struct Request {
    message: String,
    cookie: String,
    user: String,
    reply: Answer,
}

thread_local! {
    // The listeners of this thread, for the calls the bus thread hands over.
    static LISTENERS: RefCell<HashMap<u64, Weak<Inner>>> = RefCell::new(HashMap::new());
    static NEXT_ID: Cell<u64> = const { Cell::new(1) };
}

fn with_listener(id: u64, run: impl FnOnce(&Rc<Inner>)) {
    let listener = LISTENERS.with(|listeners| listeners.borrow().get(&id).and_then(Weak::upgrade));
    if let Some(listener) = listener {
        run(&listener);
    }
}

// The object on the bus, in a module of its own: its arguments keep the
// names polkit's interface gives them, which its introspection shows.
mod bus {
    #![allow(non_snake_case)]

    use std::collections::HashMap;

    use danphe_base::LoopHandle;
    use zbus::interface;
    use zbus::zvariant::OwnedValue;

    use super::{AgentError, with_listener};

    // The object on the bus: it hands each call to the loop and waits there.
    pub(super) struct Agent {
        pub(super) handle: LoopHandle,
        pub(super) listener: u64,
    }

    #[interface(name = "org.freedesktop.PolicyKit1.AuthenticationAgent")]
    impl Agent {
        async fn begin_authentication(
            &self,
            actionId: String,
            message: String,
            iconName: String,
            details: HashMap<String, String>,
            cookie: String,
            identities: Vec<(String, HashMap<String, OwnedValue>)>,
        ) -> Result<(), AgentError> {
            let _ = (actionId, iconName, details);
            // Each identity's kind and uid, read here: the values stay on this
            // thread.
            let identities: Vec<(String, u32)> = identities
                .into_iter()
                .map(|(kind, details)| {
                    let uid = details.get("uid").and_then(|value| u32::try_from(value).ok()).unwrap_or(0);
                    (kind, uid)
                })
                .collect();
            let (sender, receiver) = async_channel::bounded(1);
            let id = self.listener;
            let posted = self.handle.post(move || {
                with_listener(id, |listener| listener.begin_authentication(message, cookie, identities, sender));
            });
            if !posted {
                return Err(AgentError::cancelled("The request was cancelled"));
            }
            receiver.recv().await.unwrap_or_else(|_| Err(AgentError::cancelled("The request was cancelled")))
        }

        async fn cancel_authentication(&self, cookie: String) {
            let (sender, receiver) = async_channel::bounded::<()>(1);
            let id = self.listener;
            let posted = self.handle.post(move || {
                with_listener(id, |listener| listener.cancel_authentication(&cookie));
                let _ = sender.try_send(());
            });
            if posted {
                let _ = receiver.recv().await;
            }
        }
    }
}

use bus::Agent;

struct Inner {
    this: Weak<Inner>,
    id: u64,
    connection: RefCell<Option<zbus::Connection>>,
    object_path: RefCell<String>,
    // polkitd sends requests concurrently; the first one owns the dialog.
    queue: RefCell<VecDeque<Request>>,
    dialog: RefCell<Option<Rc<Dialog>>>,
    session: RefCell<Option<Rc<AuthSession>>>,
    // A response typed before PAM asked for one.
    response: RefCell<Option<Secret>>,
    request_pending: Cell<bool>,
    num_tries: Cell<u32>,
}

/// The agent: register it, then run the event loop.
pub struct Listener {
    inner: Rc<Inner>,
}

impl Default for Listener {
    fn default() -> Self {
        Listener::new()
    }
}

impl Listener {
    pub fn new() -> Listener {
        let id = NEXT_ID.with(|next| next.replace(next.get() + 1));
        let inner = Rc::new_cyclic(|this| Inner {
            this: this.clone(),
            id,
            connection: RefCell::new(None),
            object_path: RefCell::new(String::new()),
            queue: RefCell::new(VecDeque::new()),
            dialog: RefCell::new(None),
            session: RefCell::new(None),
            response: RefCell::new(None),
            request_pending: Cell::new(false),
            num_tries: Cell::new(0),
        });
        LISTENERS.with(|listeners| listeners.borrow_mut().insert(id, Rc::downgrade(&inner)));
        Listener { inner }
    }

    /// Puts the agent on the bus `builder` connects to, at `object_path`,
    /// follows polkit's restarts there, and registers with polkit for the
    /// login session this process runs in. False when any of it fails.
    pub fn register_agent(&self, builder: zbus::connection::Builder<'static>, object_path: &str) -> bool {
        let Some(event_loop) = EventLoop::current() else { return false };
        let agent = Agent { handle: event_loop.handle(), listener: self.inner.id };
        let builder = match builder.serve_at(object_path.to_owned(), agent) {
            Ok(builder) => builder,
            Err(_) => {
                warning!("Cannot export the authentication agent on the system bus");
                return false;
            }
        };
        let Ok(connection) = async_io::block_on(builder.build()) else { return false };
        *self.inner.object_path.borrow_mut() = object_path.to_owned();
        *self.inner.connection.borrow_mut() = Some(connection.clone());

        // polkitd forgets its agents when it restarts, e.g. on an upgrade.
        let changes = async_io::block_on(async {
            zbus::fdo::DBusProxy::new(&connection).await?.receive_name_owner_changed_with_args(&[(0, POLKIT_SERVICE)]).await
        });
        if let Ok(mut changes) = changes {
            let handle = event_loop.handle();
            let id = self.inner.id;
            connection
                .executor()
                .spawn(
                    async move {
                        while let Some(signal) = changes.next().await {
                            let Ok(args) = signal.args() else { continue };
                            let old = args.old_owner().as_ref().map(|name| name.to_string()).unwrap_or_default();
                            let new = args.new_owner().as_ref().map(|name| name.to_string()).unwrap_or_default();
                            let posted = handle.post(move || {
                                with_listener(id, |listener| listener.polkit_owner_changed(&old, &new));
                            });
                            if !posted {
                                break;
                            }
                        }
                    },
                    "polkit owner",
                )
                .detach();
        }

        self.inner.send_registration()
    }

    /// The open dialog, for tests.
    pub fn dialog(&self) -> Option<Rc<Dialog>> {
        self.inner.dialog.borrow().clone()
    }

    /// The requests waiting, the open dialog's first, for tests.
    pub fn queued(&self) -> usize {
        self.inner.queue.borrow().len()
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.inner.release_session();
        self.inner.release_dialog();
        LISTENERS.with(|listeners| listeners.borrow_mut().remove(&self.inner.id));
    }
}

impl Inner {
    fn weak(&self) -> Weak<Inner> {
        self.this.clone()
    }

    fn login_session_id(&self, connection: &zbus::Connection) -> String {
        let pid = std::process::id();
        let path: zbus::Result<OwnedObjectPath> = async_io::block_on(async {
            connection
                .call_method(
                    Some(LOGIN1_SERVICE),
                    "/org/freedesktop/login1",
                    Some("org.freedesktop.login1.Manager"),
                    "GetSessionByPID",
                    &(pid,),
                )
                .await?
                .body()
                .deserialize()
        });
        let path = match path {
            Ok(path) => path,
            Err(error) => {
                warning!("Cannot find the login session: {}", error_message(&error));
                return String::new();
            }
        };
        let id: zbus::Result<OwnedValue> = async_io::block_on(async {
            connection
                .call_method(
                    Some(LOGIN1_SERVICE),
                    path.as_str(),
                    Some("org.freedesktop.DBus.Properties"),
                    "Get",
                    &("org.freedesktop.login1.Session", "Id"),
                )
                .await?
                .body()
                .deserialize()
        });
        id.ok().and_then(|value| String::try_from(value).ok()).unwrap_or_default()
    }

    fn send_registration(&self) -> bool {
        let Some(connection) = self.connection.borrow().clone() else { return false };
        let session_id = self.login_session_id(&connection);
        if session_id.is_empty() {
            return false;
        }
        let mut details: HashMap<&str, Value<'_>> = HashMap::new();
        details.insert("session-id", Value::from(session_id.as_str()));
        let subject = ("unix-session", details);
        let object_path = self.object_path.borrow().clone();
        if zbus::zvariant::ObjectPath::try_from(object_path.as_str()).is_err() {
            return false;
        }
        // polkitd takes the object path as a string: (sa{sv})ss.
        let result = async_io::block_on(connection.call_method(
            Some(POLKIT_SERVICE),
            "/org/freedesktop/PolicyKit1/Authority",
            Some("org.freedesktop.PolicyKit1.Authority"),
            "RegisterAuthenticationAgent",
            &(subject, registration_locale(), object_path.as_str()),
        ));
        if let Err(error) = result {
            warning!("Cannot register the authentication agent: {}", error_message(&error));
            return false;
        }
        true
    }

    fn polkit_owner_changed(&self, old_owner: &str, new_owner: &str) {
        // The requests belong to the polkitd that is gone; their cookies
        // mean nothing to the next one.
        if !old_owner.is_empty() {
            self.drop_requests();
        }
        if !new_owner.is_empty() {
            self.send_registration();
        }
    }

    fn drop_requests(&self) {
        self.release_session();
        self.release_dialog();
        self.forget_response();
        self.request_pending.set(false);
        loop {
            let request = self.queue.borrow_mut().pop_front();
            let Some(request) = request else { break };
            reply(&request, Outcome::Withdrawn);
        }
    }

    fn forget_response(&self) {
        // Wiped as it goes.
        self.response.borrow_mut().take();
    }

    fn begin_authentication(
        &self,
        message: String,
        cookie: String,
        identities: Vec<(String, u32)>,
        reply: Answer,
    ) {
        // polkitd lists administrators in no useful order; prefer the one
        // at the keyboard.
        let session_uid = danphe_base::users::current_uid();
        let mut user = String::new();
        for (kind, uid) in &identities {
            if kind != "unix-user" {
                continue;
            }
            if user.is_empty() || *uid == session_uid {
                user = danphe_base::users::user_by_id(*uid).map(|entry| entry.name).unwrap_or_default();
            }
            if *uid == session_uid {
                break;
            }
        }
        if user.is_empty() {
            let _ = reply.try_send(Err(AgentError::failed("No user to authenticate as")));
            return;
        }
        self.queue.borrow_mut().push_back(Request { message, cookie, user, reply });
        self.start_next();
    }

    fn cancel_authentication(&self, cookie: &str) {
        let index = self.queue.borrow().iter().position(|request| request.cookie == cookie);
        let Some(index) = index else { return };
        if index == 0 && self.dialog.borrow().is_some() {
            self.finish_current(Outcome::Withdrawn);
            return;
        }
        let request = self.queue.borrow_mut().remove(index);
        if let Some(request) = request {
            reply(&request, Outcome::Withdrawn);
        }
    }

    fn start_next(&self) {
        if self.dialog.borrow().is_some() {
            return;
        }
        let (message, user) = {
            let queue = self.queue.borrow();
            let Some(request) = queue.front() else { return };
            (request.message.clone(), request.user.clone())
        };
        let dialog = Dialog::new(&message, &user);
        let weak = self.weak();
        dialog.set_on_accepted(move || {
            if let Some(inner) = weak.upgrade() {
                inner.on_dialog_accepted();
            }
        });
        let weak = self.weak();
        dialog.set_on_cancel(move || {
            if let Some(inner) = weak.upgrade() {
                inner.finish_current(Outcome::Dismissed);
            }
        });
        *self.dialog.borrow_mut() = Some(dialog.clone());
        dialog.show();
        self.num_tries.set(0);
        self.start_session();
    }

    fn start_session(&self) {
        let (user, cookie) = {
            let queue = self.queue.borrow();
            let Some(request) = queue.front() else { return };
            (request.user.clone(), request.cookie.clone())
        };
        self.forget_response();
        self.request_pending.set(false);

        let session = Rc::new(AuthSession::new());
        let weak = self.weak();
        session.set_on_request(move |prompt, echo| {
            if let Some(inner) = weak.upgrade() {
                inner.on_request(&prompt, echo);
            }
        });
        let weak = self.weak();
        session.set_on_notice(move |text, error| {
            if let Some(inner) = weak.upgrade() {
                inner.on_notice(&text, error);
            }
        });
        let weak = self.weak();
        session.set_on_completed(move |gained| {
            if let Some(inner) = weak.upgrade() {
                inner.on_completed(gained);
            }
        });
        *self.session.borrow_mut() = Some(session.clone());
        session.start(&user, &cookie);
    }

    fn release_session(&self) {
        let Some(session) = self.session.borrow_mut().take() else { return };
        // It may be what is calling; it goes on the next turn.
        session.clear_callbacks();
        danphe_base::event_loop::post(move || drop(session));
    }

    fn release_dialog(&self) {
        let Some(dialog) = self.dialog.borrow_mut().take() else { return };
        // A button of it may be what is calling; it goes on the next turn.
        dialog.clear_callbacks();
        dialog.hide();
        danphe_base::event_loop::post(move || drop(dialog));
    }

    fn finish_current(&self, outcome: Outcome) {
        self.release_session();
        self.release_dialog();
        self.forget_response();
        self.request_pending.set(false);
        let request = self.queue.borrow_mut().pop_front();
        if let Some(request) = request {
            reply(&request, outcome);
        }
        self.start_next();
    }

    fn on_request(&self, prompt: &str, echo: bool) {
        let response = self.response.borrow_mut().take();
        if let Some(response) = response {
            let session = self.session.borrow().clone();
            if let Some(session) = session {
                session.respond(&response);
            }
            return;
        }
        self.request_pending.set(true);
        let dialog = self.dialog.borrow().clone();
        if let Some(dialog) = dialog {
            dialog.set_request(&prompt_label(prompt), echo);
        }
    }

    fn on_notice(&self, text: &str, error: bool) {
        let dialog = self.dialog.borrow().clone();
        if let Some(dialog) = dialog {
            dialog.set_notice(text, error);
        }
    }

    fn on_completed(&self, gained_authorization: bool) {
        self.release_session();
        if gained_authorization {
            self.finish_current(Outcome::Completed);
            return;
        }
        self.num_tries.set(self.num_tries.get() + 1);
        if self.num_tries.get() < MAX_TRIES {
            let dialog = self.dialog.borrow().clone();
            if let Some(dialog) = dialog {
                dialog.authentication_failure();
            }
            self.start_session();
            return;
        }
        self.finish_current(Outcome::Completed);
    }

    fn on_dialog_accepted(&self) {
        let Some(dialog) = self.dialog.borrow().clone() else { return };
        let response = dialog.take_password();
        dialog.set_notice("", false);
        let session = self.session.borrow().clone();
        if let (true, Some(session)) = (self.request_pending.get(), session) {
            self.request_pending.set(false);
            session.respond(&response);
            return;
        }
        *self.response.borrow_mut() = Some(response);
    }
}

fn reply(request: &Request, outcome: Outcome) {
    let _ = request.reply.try_send(answer(outcome));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plain_password_prompt_is_the_placeholder() {
        assert_eq!(prompt_label("Password: "), "");
        assert_eq!(prompt_label("  password:"), "");
        assert_eq!(prompt_label("Passwort: "), "Passwort");
        assert_eq!(prompt_label("密码："), "密码");
        assert_eq!(prompt_label("Verification code::"), "Verification code");
        assert_eq!(prompt_label(""), "");
    }
}
