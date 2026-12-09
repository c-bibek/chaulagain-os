// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Keeps the machine from sleeping, for idleness or with the lid closed,
//! while held: a logind block inhibitor, which goes with the process too.

use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use futures_lite::{FutureExt, StreamExt};
use zbus::message::Type as MessageType;
use zbus::{Connection, Message, MessageStream};

const LOGIN_SERVICE: &str = "org.freedesktop.login1";
const LOGIN_PATH: &str = "/org/freedesktop/login1";
const LOGIN_INTERFACE: &str = "org.freedesktop.login1.Manager";

/// idle holds off the power service's idle suspend, sleep refuses its
/// Suspend calls, and handle-lid-switch keeps logind's own lid action from
/// sleeping.
pub const WHAT: &str = "sleep:idle:handle-lid-switch";
pub const WHO: &str = "Danphe Installer";
pub const WHY: &str = "Installing the system";
pub const MODE: &str = "block";

/// How long logind may take, as the system's bus library waits by default.
const CALL_TIMEOUT: Duration = Duration::from_secs(25);

#[derive(Default)]
struct State {
    wanted: bool,
    inhibiting: bool,
    inhibitor: Option<OwnedFd>,
}

/// Cheap to clone: clones share the inhibitor.
#[derive(Clone, Default)]
pub struct KeepAwake {
    state: Arc<Mutex<State>>,
}

// logind's answer: the inhibitor, or the error's message.
async fn answer(mut replies: MessageStream, call: &Message) -> Result<OwnedFd, String> {
    let serial = call.primary_header().serial_num();
    let reply = async {
        while let Some(Ok(message)) = replies.next().await {
            if message.header().reply_serial() == Some(serial) {
                return Some(message);
            }
        }
        None
    };
    let late = async {
        async_io::Timer::after(CALL_TIMEOUT).await;
        Some(Err("Method call timed out".to_owned()))
    };
    let reply = async { reply.await.map(Ok) }.or(late).await;
    match reply {
        Some(Ok(message)) if message.message_type() == MessageType::MethodReturn => {
            match message.body().deserialize::<zbus::zvariant::OwnedFd>() {
                Ok(fd) => Ok(fd.into()),
                Err(_) => Err(String::new()),
            }
        }
        Some(Ok(message)) => Err(message.body().deserialize::<String>().unwrap_or_default()),
        Some(Err(message)) => Err(message),
        None => Err("Connection terminated".to_owned()),
    }
}

impl KeepAwake {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Asks logind on `connection` for the inhibitor, unless it is held or
    /// asked for; the call is on its way when this returns, and the answer
    /// kept while still wanted then.
    pub async fn hold(&self, connection: &Connection) {
        {
            let mut state = self.state();
            state.wanted = true;
            if state.inhibitor.is_some() || state.inhibiting {
                return;
            }
            state.inhibiting = true;
        }
        let call = Message::method_call(LOGIN_PATH, "Inhibit")
            .and_then(|call| call.destination(LOGIN_SERVICE))
            .and_then(|call| call.interface(LOGIN_INTERFACE))
            .and_then(|call| call.build(&(WHAT, WHO, WHY, MODE)));
        // Listening before the call goes out, so the answer cannot pass by.
        let replies = MessageStream::from(connection);
        let sent = match call {
            Ok(call) => connection.send(&call).await.map(|()| call),
            Err(error) => Err(error),
        };
        let call = match sent {
            Ok(call) => call,
            Err(error) => {
                self.state().inhibiting = false;
                warning!("danphe-installer: cannot keep the machine awake: {error}");
                return;
            }
        };
        let this = self.clone();
        let waiting = async move {
            let answer = answer(replies, &call).await;
            let mut state = this.state();
            state.inhibiting = false;
            match answer {
                Ok(inhibitor) if state.wanted => state.inhibitor = Some(inhibitor),
                Ok(_) => {}
                Err(message) => {
                    drop(state);
                    warning!("danphe-installer: cannot keep the machine awake: {message}");
                }
            }
        };
        connection.executor().spawn(waiting, "keep awake").detach();
    }

    /// Lets the machine sleep again; an answer still to come is dropped.
    pub fn release(&self) {
        let mut state = self.state();
        state.wanted = false;
        state.inhibitor = None;
    }

    pub fn is_held(&self) -> bool {
        self.state().inhibitor.is_some()
    }
}
