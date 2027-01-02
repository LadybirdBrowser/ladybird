/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Writes what scripts left behind in a realm to a file, and loads it into a new realm of another process, where scripts
//! go on with it. This is for pages that are saved to disk while they are live.
//!
//! The file has the state that the specification gives each object, and none of what this engine keeps for speed: an
//! object is its [[Prototype]], whether it is [[Extensible]], and its own properties in their order. So there are no
//! shapes, no compiled code and no addresses in it. LibSnapshot has the walk over all that is reachable, and the records
//! that a file consists of. Most types say with `#[derive(Snapshot)]` what becomes of their fields, and a few do it
//! themselves.
//!
//! - `kinds` has all types of cells that a file can have. A page with a cell of another type is not saved.
//! - `writer` and `loader` have what there is once in a file, and what the cells that others need first are made from.
//! - `fields` is about values, property keys and references between cells.
//! - `embedder` has what else a page can have that is not of the language, such as the nodes of a document.
//! - `weak` is about what does not keep other objects alive.
//! - `object` has the state of an object, and `primitives` strings, symbols and BigInts.
//! - `code` is about functions, the sources that they are in, and where their variables are.
//! - `frames` is about functions that are paused, and `paused_code` about what their code has left in registers.
//! - `builtins` is about the objects that every realm has, and `builtin_changes` about what scripts changed about them,
//!   which is all that the file has of them.
//!
//! Changes elsewhere in LibJS can need something here:
//!
//! - A page with cells of a new class is not saved before the class has a line in `kinds!`.
//! - What constructors put in the flags or the class bits of an object has to be in `object::marks_of_class`. A page with
//!   such an object is not saved before that.
//! - What a built-in object keeps besides its properties has to be in `builtin_changes::Slots`. Nothing tells when it is
//!   missing there, and the page loses it.
//! - A native function that captures something needs a line in `kinds_of_closures!`.
//! - If a new instruction leaves a cell of the engine in a register, `paused_code::contents_before_each` has to know it.
//!   One that takes such a cell from a register without a look has to be in `paused_code::register_with_engine_cell`, or
//!   a damaged file can make it take something else for that.
//! - A new field of ExecutionContext has to be in `frames`. Nothing tells when it is missing there.
//! - What scripts can come to although only the VM leads to it, such as the modules that later imports give, has to be
//!   among the roots of `write_realm`. Nothing tells when it is missing there.

mod builtin_changes;
mod builtins;
pub mod code;
pub mod embedder;
mod fields;
pub mod frames;
pub mod kinds;
mod loader;
pub mod object;
mod paused_code;
mod primitives;
pub mod weak;
mod writer;

pub use crate::runtime::error_data::SavedErrorData;
pub use embedder::{Embedder, EmbedderWithPage, HiddenObjects, HostDefined, KindsInHostDefined};
pub use fields::{PropertyValue, read_name, write_name};
pub use kinds::{KindWithHead, header};
pub use libsnapshot_rust::Refusal;
pub use loader::{RealmLoader, load_realm, load_realm_with, next_cell};
pub use writer::{RealmWriter, collect_garbage_before_writing, write_realm, write_realm_with};

/// Takes a file for damaged unless `is_as_written` holds.
pub(crate) fn expect(is_as_written: bool, otherwise: &str) -> Result<(), Refusal> {
    match is_as_written {
        true => Ok(()),
        false => Err(Refusal::damaged(otherwise)),
    }
}
