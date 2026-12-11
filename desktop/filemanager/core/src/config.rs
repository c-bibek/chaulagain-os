// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! ~/.config/danphe/filemanager.conf, the file manager's settings, which
//! this process alone writes.

use std::sync::Mutex;

static OVERRIDDEN: Mutex<String> = Mutex::new(String::new());

pub fn settings_file() -> String {
    let overridden = OVERRIDDEN.lock().unwrap_or_else(|e| e.into_inner());
    if overridden.is_empty() { danphe_base::paths::danphe_config("filemanager") } else { overridden.clone() }
}

/// Another file for every setting, for tests and tools; before first use.
pub fn set_settings_file(path: &str) {
    *OVERRIDDEN.lock().unwrap_or_else(|e| e.into_inner()) = path.to_owned();
}
