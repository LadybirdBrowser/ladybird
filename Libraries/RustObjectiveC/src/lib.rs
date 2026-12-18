/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Objective-C runtime of macOS, as Rust drives it: objects and the messages sent to them, blocks that run Rust
//! closures, classes whose methods are Rust closures, dispatch queues, and frameworks that are loaded at run time.
//!
//! Everything is declared by hand from the C interfaces of libobjc and libSystem, which are all that this links. Other
//! frameworks are loaded at run time, by those who need them. Each module states the rules that keep its part sound.

#![cfg(target_os = "macos")]

mod block;
mod class;
mod dispatch;
mod encoding;
mod image;
mod runtime;
mod signature;
#[cfg(test)]
mod test_support;

pub use block::{Block, BlockFunction, OnceBlockFunction};
pub use class::{ClassDefinition, DefinedClass, MethodFunction};
pub use dispatch::DispatchQueue;
pub use encoding::{Bool, Encode};
pub use image::LoadedImage;
pub use runtime::{
    AutoreleasePool, Class, Id, MessageArguments, ObjcBool, RawId, Sel, ThreadSafeId, address_of_symbol,
    cached_selector, send,
};
pub use signature::Signature;
