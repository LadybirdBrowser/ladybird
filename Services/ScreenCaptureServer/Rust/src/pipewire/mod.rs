/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Capturing the monitors and windows that the user chose through the desktop's ScreenCast portal, with PipeWire.
//!
//! Hub has the portal ask the user, and hands the server the node that the portal names and the connection to PipeWire
//! that the portal opened, which reaches that node alone. Each stream of a source is a stream of PipeWire of its own on
//! that connection, which takes the frames that the desktop makes of the source in memory that the process maps, and
//! converts them on the CPU. The cursor is part of the frames where the desktop can draw it there.

#[cfg(target_os = "linux")]
mod capture_backend;
#[cfg(target_os = "linux")]
mod library;
pub mod pods;
#[cfg(target_os = "linux")]
mod source;
#[cfg(target_os = "linux")]
mod stream;
mod stream_driver;
#[cfg(test)]
mod tests;

#[cfg(target_os = "linux")]
pub use capture_backend::PipeWireBackend;
