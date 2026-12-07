// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Calls whose answer nobody waits for: sent at once, in order with what
//! the caller sends next, and answered later on the connection's executor.

use std::future::Future;
use std::time::Duration;

use async_io::Timer;
use futures_lite::{FutureExt, future};
use zbus::Connection;
use zbus::message::Message;

/// How long a call waits for its answer, as the system's bus library has it.
const TIMEOUT: Duration = Duration::from_secs(25);
const TIMED_OUT: &str = "Method call timed out";

/// What a failed call's error says, as its error reply put it.
pub fn error_message(error: &zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(_, message, _) => message.clone().unwrap_or_default(),
        other => other.to_string(),
    }
}

/// Starts `call`, which sends a method call and waits for its reply, so
/// that the call goes out now; `done` gets the reply, or what its error
/// says, once it comes, or after 25 seconds without one, and runs to its
/// end before anything else of this call.
pub async fn call_detached<F>(
    connection: &Connection,
    call: impl Future<Output = zbus::Result<Message>> + Send + 'static,
    done: impl FnOnce(Result<Message, String>) -> F + Send + 'static,
) where
    F: Future<Output = ()> + Send + 'static,
{
    let mut call = Box::pin(async move {
        let reply = async { call.await.map_err(|error| error_message(&error)) }
            .or(async {
                Timer::after(TIMEOUT).await;
                Err(TIMED_OUT.to_owned())
            })
            .await;
        done(reply).await;
    });
    // Polled once here, which sends it; the rest runs on its own.
    if future::poll_once(&mut call).await.is_none() {
        connection.executor().spawn(call, "call").detach();
    }
}
