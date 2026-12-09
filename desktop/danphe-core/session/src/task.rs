// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Work on the event loop that can be called off, and following who owns
//! a bus name.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Poll, Waker};

use danphe_base::EventLoop;
use futures_lite::{StreamExt, future};
use zbus::message::Type;
use zbus::{Connection, MatchRule, MessageStream};

use crate::bus;

#[derive(Default)]
struct AbortState {
    aborted: Cell<bool>,
    waker: RefCell<Option<Waker>>,
}

/// Calls off a task from [`spawn`]; dropping the handle calls it off too.
pub struct Task {
    state: Rc<AbortState>,
}

impl Task {
    pub fn abort(&self) {
        self.state.aborted.set(true);
        if let Some(waker) = self.state.waker.borrow_mut().take() {
            waker.wake();
        }
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        self.abort();
    }
}

/// Runs `work` on the thread's loop until it is done or called off; what
/// it holds goes with it.
pub fn spawn(work: impl Future<Output = ()> + 'static) -> Task {
    let state = Rc::new(AbortState::default());
    let watched = state.clone();
    let aborted = future::poll_fn(move |context| {
        if watched.aborted.get() {
            return Poll::Ready(());
        }
        *watched.waker.borrow_mut() = Some(context.waker().clone());
        Poll::Pending
    });
    if let Some(event_loop) = EventLoop::current() {
        event_loop.spawn_local(future::or(work, aborted));
    }
    Task { state }
}

/// Who owns a name now and after each change: the owner first, as the bus
/// says it, unless a change came first; an empty owner while there is none.
pub struct NameOwners {
    changes: Option<MessageStream>,
    initial: Option<String>,
}

impl NameOwners {
    pub async fn new(connection: &Connection, name: &str) -> NameOwners {
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender("org.freedesktop.DBus")
            .and_then(|rule| rule.path("/org/freedesktop/DBus"))
            .and_then(|rule| rule.interface("org.freedesktop.DBus"))
            .and_then(|rule| rule.member("NameOwnerChanged"))
            .and_then(|rule| rule.arg(0, name.to_owned()))
            .map(|rule| rule.build());
        let changes = match rule {
            Ok(rule) => MessageStream::for_match_rule(rule, connection, None).await.ok(),
            Err(_) => None,
        };
        let initial = async {
            let reply = bus::call(
                connection,
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "GetNameOwner",
                &(name,),
                bus::DEFAULT_TIMEOUT,
            )
            .await;
            Some(reply.ok().and_then(|reply| reply.body().deserialize::<String>().ok()).unwrap_or_default())
        };
        let mut changes = changes;
        // The answer counts only when no change came before it.
        let first_change = async {
            match changes.as_mut() {
                Some(stream) => next_owner(stream).await,
                None => future::pending().await,
            }
        };
        let first = future::or(async { Err(initial.await) }, async { Ok(first_change.await) }).await;
        let mut owners = NameOwners { changes, initial: None };
        match first {
            Err(initial) => owners.initial = initial,
            Ok(Some(change)) => owners.initial = Some(change),
            Ok(None) => owners.changes = None,
        }
        owners
    }

    /// The next owner; nothing once the connection closed.
    pub async fn next(&mut self) -> Option<String> {
        if let Some(initial) = self.initial.take() {
            return Some(initial);
        }
        next_owner(self.changes.as_mut()?).await
    }
}

// The new owner of the next change that reads.
async fn next_owner(changes: &mut MessageStream) -> Option<String> {
    loop {
        let message = changes.next().await?.ok()?;
        if let Some(owner) = new_owner(&message) {
            return Some(owner);
        }
    }
}

fn new_owner(message: &zbus::Message) -> Option<String> {
    let (_, _, owner): (String, String, String) = message.body().deserialize().ok()?;
    Some(owner)
}

/// Runs `callback` with the owner of `name` at once and on every change,
/// until the task is called off.
pub fn watch_name(connection: Connection, name: &str, callback: impl Fn(&str) + 'static) -> Task {
    let name = name.to_owned();
    spawn(async move {
        let mut owners = NameOwners::new(&connection, &name).await;
        while let Some(owner) = owners.next().await {
            callback(&owner);
        }
    })
}

/// Waits for `work` on the calling thread.
pub fn block_on<T>(work: impl Future<Output = T>) -> T {
    async_io::block_on(pin!(work))
}
