// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The computer's accounts, as org.freedesktop.Accounts keeps them, and
//! the pictures they show.

mod account_picture;
mod accounts_manager;
mod user_account;

pub use account_picture::{DEFAULT_PICTURE_DIRECTORY, picture_color, preset_pictures, random_preset_picture};
pub use accounts_manager::{AccountPtr, AccountsManager};
pub use user_account::{AccountType, PasswordMode, UserAccount};
