// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! What an operation reports as it goes and asks when it must, and how it
//! is cancelled.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::error::{Error, Result};

/// What happens when the destination exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum ConflictPolicy {
    Fail = 0,
    Skip = 1,
    /// "name (1).ext" beside it.
    KeepBoth = 2,
    Replace = 3,
    /// Asks [`OperationContext::conflict`], else fails.
    Ask = 4,
}

impl ConflictPolicy {
    /// The policy of the number, as the operations service sends it.
    pub fn from_i32(value: i32) -> Option<ConflictPolicy> {
        match value {
            0 => Some(ConflictPolicy::Fail),
            1 => Some(ConflictPolicy::Skip),
            2 => Some(ConflictPolicy::KeepBoth),
            3 => Some(ConflictPolicy::Replace),
            4 => Some(ConflictPolicy::Ask),
            _ => None,
        }
    }
}

/// An operation's state and callbacks. The callbacks run on the thread the
/// operation runs on.
pub struct OperationContext {
    /// Set from anywhere to cancel; the operation fails with ECANCELED at its
    /// next checkpoint.
    pub canceled: Arc<AtomicBool>,
    /// Another operation's flag that cancels this one too.
    pub cancel_flag: Option<Arc<AtomicBool>>,
    /// The item the operation is at.
    pub current_item: Option<Box<dyn Fn(&OsStr)>>,
    pub bytes: u64,
    pub files: u64,
    /// Space the regular files found by a size scan occupy, without sparse
    /// holes.
    pub allocated: u64,
    /// Bytes and files done so far.
    pub progress: Option<Box<dyn Fn(u64, u64)>>,
    /// Asked for a conflict under [`ConflictPolicy::Ask`] with the source
    /// and the destination; the answer is any other policy.
    pub conflict: Option<Box<dyn Fn(&OsStr, &OsStr) -> ConflictPolicy>>,
    /// Asked once, before the operation first changes a folder only an
    /// administrator may change; false cancels it. Unset goes on, and the
    /// system asks for the administrator.
    pub authorize: Option<Box<dyn Fn(&OsStr) -> bool>>,
    pub authorized: bool,
    /// Set once a Replace merges into an existing folder, which then holds
    /// more than was copied.
    pub merged: bool,
}

impl Default for OperationContext {
    fn default() -> Self {
        OperationContext {
            canceled: Arc::new(AtomicBool::new(false)),
            cancel_flag: None,
            current_item: None,
            bytes: 0,
            files: 0,
            allocated: 0,
            progress: None,
            conflict: None,
            authorize: None,
            authorized: false,
            merged: false,
        }
    }
}

impl OperationContext {
    pub fn new() -> OperationContext {
        OperationContext::default()
    }

    pub fn is_canceled(&self) -> bool {
        self.canceled.load(Ordering::SeqCst) || self.cancel_flag.as_ref().is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    /// Fails with ECANCELED on `path` once cancelled; otherwise reports
    /// `path`, unless empty, as the current item.
    pub fn checkpoint(&self, path: &[u8]) -> Result<()> {
        if self.is_canceled() {
            return Err(Error::new(libc::ECANCELED, OsStr::from_bytes(path)));
        }
        if !path.is_empty() {
            if let Some(current_item) = &self.current_item {
                current_item(OsStr::from_bytes(path));
            }
        }
        Ok(())
    }

    /// Counts `amount` bytes more and reports the progress.
    pub fn advance(&mut self, amount: u64) {
        self.bytes += amount;
        if let Some(progress) = &self.progress {
            progress(self.bytes, self.files);
        }
    }

    /// The flags that cancel this operation, for work on other threads.
    pub(crate) fn cancellation(&self) -> Cancellation {
        Cancellation { canceled: self.canceled.clone(), flag: self.cancel_flag.clone() }
    }
}

/// An operation's cancel flags, which threads share.
#[derive(Clone)]
pub(crate) struct Cancellation {
    canceled: Arc<AtomicBool>,
    flag: Option<Arc<AtomicBool>>,
}

impl Cancellation {
    pub fn is_canceled(&self) -> bool {
        self.canceled.load(Ordering::SeqCst) || self.flag.as_ref().is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    pub fn checkpoint(&self) -> Result<()> {
        if self.is_canceled() { Err(Error::new(libc::ECANCELED, "")) } else { Ok(()) }
    }
}
