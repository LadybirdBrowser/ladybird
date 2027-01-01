/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What it takes to keep a live page on the disk, with the whole state of its scripts and its document, and to bring it
//! back after the browser was closed or the computer restarted.
//!
//! - `container` is the file that such a page is in, compressed and sealed.
//! - `stream` has the bytes of the values in it, `wire` the types of these values.
//! - `body` is all that the container holds: the objects of a page, each as a record of its state.
//! - `kind` is what one type of object has to say for that. What the objects of a language or of a document are is not
//!   known here, but said where they are defined.
//! - `writer` saves everything that a page leads to, and `loader` makes it again.
//! - `state` and `field` are what a type has to do to be a kind, or a value in one. `#[derive(Snapshot)]` writes that
//!   code from what each field of the type says about itself.

extern crate self as libsnapshot_rust;

// The unit tests link through it what the libraries that link the crate link it with.
#[cfg(test)]
use ladybird_test_links as _;

pub mod body;
#[cfg(feature = "container")]
pub mod container;
pub mod field;
pub mod kind;
pub mod loader;
mod refusal;
mod state;
pub mod stream;
pub mod wire;
pub mod writer;

pub use field::SnapshotField;
pub use kind::{AnyCell, Kind, Rule};
pub use libsnapshot_rust_macros::Snapshot;
pub use loader::Loader;
pub use refusal::Refusal;
pub use state::{Outcome, Snapshot};
pub use wire::{Field, Wire};
pub use writer::{Cells, Writer};

#[cfg(test)]
#[path = "../../../../AK/Rust/strings_without_ak.rs"]
mod strings_without_ak;

#[cfg(test)]
mod tests;
