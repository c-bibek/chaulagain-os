// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! danphe-screenrecorder: the shell's screen recordings, captured through
//! the compositor and encoded here, so neither the shell nor the compositor
//! ever encodes. It captures only on the Wayland connection the shell
//! starts it with (WAYLAND_SOCKET), not by its path. Frames come as
//! DMA-BUFs and stay on the GPU through VA-API where it can.

#[macro_use]
mod log;

pub mod audio;
pub mod capture;
pub mod cli;
pub mod encoder;
pub mod ffi;
pub mod geometry;
pub mod gpu_pattern;
pub mod image;
pub mod options;
pub mod recorder;
pub mod task_thread;

pub mod protocols {
    include!(concat!(env!("OUT_DIR"), "/client_protocols.rs"));
}
