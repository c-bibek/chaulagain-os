// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! org.bluez.Agent1, the pairing agent BlueZ asks for codes and consent.
//!
//! The calls arrive on the bus connection's own thread; each is handed to
//! the loop, where the manager decides, and is answered when it has, now
//! or once the user did.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Weak;

use danphe_base::LoopHandle;
use zbus::DBusError;
use zbus::message::Header;
use zbus::names::ErrorName;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use super::manager::Manager;
use crate::variant;

/// How a call is answered.
#[derive(Debug)]
pub(crate) enum Answer {
    Empty,
    Text(String),
    Number(u32),
    Error(String, String),
}

/// A call the manager answers, now or later; dropped unanswered, it is
/// turned down as cancelled.
pub(crate) struct AgentCall {
    pub member: String,
    pub sender: String,
    pub arguments: Vec<OwnedValue>,
    answer: Option<async_channel::Sender<Answer>>,
}

impl AgentCall {
    pub fn argument<T: variant::FromVariant>(&self, index: usize) -> Option<T> {
        self.arguments.get(index).and_then(|value| variant::get(value))
    }

    pub fn reply(mut self, answer: Answer) {
        if let Some(sender) = self.answer.take() {
            let _ = sender.try_send(answer);
        }
    }

    pub fn reply_error(self, name: &str, message: &str) {
        self.reply(Answer::Error(name.to_owned(), message.to_owned()));
    }
}

impl Drop for AgentCall {
    fn drop(&mut self) {
        if let Some(sender) = self.answer.take() {
            let _ = sender.try_send(Answer::Error("org.bluez.Error.Canceled".into(), "Pairing request dismissed.".into()));
        }
    }
}

thread_local! {
    // The managers the agents' calls go to, by the agent's id.
    static MANAGERS: RefCell<HashMap<u64, Weak<Manager>>> = RefCell::new(HashMap::new());
}

pub(crate) fn register(id: u64, manager: Weak<Manager>) {
    MANAGERS.with(|managers| managers.borrow_mut().insert(id, manager));
}

pub(crate) fn unregister(id: u64) {
    MANAGERS.with(|managers| managers.borrow_mut().remove(&id));
}

/// An error answer: its D-Bus name and message.
#[derive(Debug)]
pub(crate) struct AgentError {
    name: String,
    message: String,
}

impl DBusError for AgentError {
    fn create_reply(&self, call: &Header<'_>) -> zbus::Result<zbus::Message> {
        zbus::Message::error(call, self.name())?.build(&(self.message.as_str(),))
    }

    fn name(&self) -> ErrorName<'_> {
        ErrorName::try_from(self.name.as_str()).unwrap_or_else(|_| ErrorName::from_static_str_unchecked("org.bluez.Error.Failed"))
    }

    fn description(&self) -> Option<&str> {
        Some(&self.message)
    }
}

pub(crate) struct Agent {
    pub id: u64,
    pub handle: LoopHandle,
}

impl Agent {
    async fn ask(&self, header: &Header<'_>, member: &str, arguments: Vec<OwnedValue>) -> Result<Answer, AgentError> {
        let (sender, receiver) = async_channel::bounded(1);
        let call_sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
        let id = self.id;
        let member = member.to_owned();
        let call = (member, call_sender, arguments, sender);
        let posted = self.handle.post(move || {
            let (member, sender, arguments, answer) = call;
            let call = AgentCall { member, sender, arguments, answer: Some(answer) };
            let manager = MANAGERS.with(|managers| managers.borrow().get(&id).and_then(Weak::upgrade));
            match manager {
                Some(manager) => manager.handle_agent_call(call),
                None => call.reply_error("org.bluez.Error.Rejected", "Agent unavailable"),
            }
        });
        if !posted {
            return Err(AgentError { name: "org.bluez.Error.Rejected".into(), message: "Agent unavailable".into() });
        }
        match receiver.recv().await {
            Ok(Answer::Error(name, message)) => Err(AgentError { name, message }),
            Ok(answer) => Ok(answer),
            Err(_) => Err(AgentError { name: "org.bluez.Error.Canceled".into(), message: "Pairing request dismissed.".into() }),
        }
    }
}

fn path(device: &OwnedObjectPath) -> OwnedValue {
    variant::object_path(device.as_str())
}

fn wrong_answer() -> AgentError {
    AgentError { name: "org.bluez.Error.Failed".into(), message: "Unexpected answer".into() }
}

#[zbus::interface(name = "org.bluez.Agent1")]
impl Agent {
    async fn release(&self, #[zbus(header)] header: Header<'_>) -> Result<(), AgentError> {
        self.ask(&header, "Release", vec![]).await.map(|_| ())
    }

    async fn request_pin_code(&self, #[zbus(header)] header: Header<'_>, device: OwnedObjectPath) -> Result<String, AgentError> {
        match self.ask(&header, "RequestPinCode", vec![path(&device)]).await? {
            Answer::Text(code) => Ok(code),
            _ => Err(wrong_answer()),
        }
    }

    async fn display_pin_code(&self, #[zbus(header)] header: Header<'_>, device: OwnedObjectPath, pincode: String) -> Result<(), AgentError> {
        self.ask(&header, "DisplayPinCode", vec![path(&device), variant::string(&pincode)]).await.map(|_| ())
    }

    async fn request_passkey(&self, #[zbus(header)] header: Header<'_>, device: OwnedObjectPath) -> Result<u32, AgentError> {
        match self.ask(&header, "RequestPasskey", vec![path(&device)]).await? {
            Answer::Number(passkey) => Ok(passkey),
            _ => Err(wrong_answer()),
        }
    }

    async fn display_passkey(
        &self,
        #[zbus(header)] header: Header<'_>,
        device: OwnedObjectPath,
        passkey: u32,
        entered: u16,
    ) -> Result<(), AgentError> {
        let arguments = vec![path(&device), OwnedValue::from(passkey), OwnedValue::from(entered)];
        self.ask(&header, "DisplayPasskey", arguments).await.map(|_| ())
    }

    async fn request_confirmation(&self, #[zbus(header)] header: Header<'_>, device: OwnedObjectPath, passkey: u32) -> Result<(), AgentError> {
        self.ask(&header, "RequestConfirmation", vec![path(&device), OwnedValue::from(passkey)]).await.map(|_| ())
    }

    async fn request_authorization(&self, #[zbus(header)] header: Header<'_>, device: OwnedObjectPath) -> Result<(), AgentError> {
        self.ask(&header, "RequestAuthorization", vec![path(&device)]).await.map(|_| ())
    }

    async fn authorize_service(&self, #[zbus(header)] header: Header<'_>, device: OwnedObjectPath, uuid: String) -> Result<(), AgentError> {
        self.ask(&header, "AuthorizeService", vec![path(&device), variant::string(&uuid)]).await.map(|_| ())
    }

    async fn cancel(&self, #[zbus(header)] header: Header<'_>) -> Result<(), AgentError> {
        self.ask(&header, "Cancel", vec![]).await.map(|_| ())
    }
}
