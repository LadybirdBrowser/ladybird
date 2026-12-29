/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The promises that the methods of nodes return, which the Rust bindings make, and settle for this crate.

use core::ffi::c_void;
use core::ptr::NonNull;
use std::sync::OnceLock;

use libgc_api::{ForeignCellRoot, Trace};

use super::trace::WrappableMember;

/// A live promise, held on the stack, which keeps it alive.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct PromiseRef(NonNull<c_void>);

impl PromiseRef {
    /// # Safety
    ///
    /// `cell` must be the start of the cell of a live promise of the bindings.
    pub unsafe fn from_cell(cell: NonNull<c_void>) -> Self {
        Self(cell)
    }

    /// The start of the cell of the live promise.
    pub fn cell(self) -> NonNull<c_void> {
        self.0
    }
}

pub struct PromiseHooks {
    /// Resolves the promise with undefined. Can run script.
    pub resolve: fn(PromiseRef),
    /// Rejects each of the promises with one DOMException with the name and the message. Can run script.
    pub reject: fn(&[PromiseRef], name: &str, message: &str),
}

static HOOKS: OnceLock<PromiseHooks> = OnceLock::new();

pub(crate) fn hooks() -> &'static PromiseHooks {
    HOOKS
        .get()
        .expect("the bindings register the promise hooks before any promise exists")
}

/// Registers how the bindings settle promises, which each agent does as it starts. All of them register the same hooks,
/// of which the first stay.
pub fn register_promise_hooks(hooks: PromiseHooks) {
    HOOKS.get_or_init(|| hooks);
}

/// A promise that a node keeps until it settles it.
#[derive(Trace)]
#[repr(transparent)]
pub(crate) struct PromiseMember(WrappableMember);

impl From<PromiseRef> for PromiseMember {
    fn from(promise: PromiseRef) -> Self {
        let member = WrappableMember::null();
        member.set(promise.0);
        Self(member)
    }
}

impl PromiseMember {
    pub(crate) fn get(&self) -> PromiseRef {
        PromiseRef(self.0.get().expect("the member was made of a promise"))
    }
}

/// Keeps promises alive that a node kept until now.
pub(crate) struct PromiseRoots(Vec<ForeignCellRoot>);

impl PromiseRoots {
    pub(crate) fn new(promises: &[PromiseMember]) -> Self {
        // SAFETY: The node kept the promises alive until now, and it lives on the thread that owns their heap.
        let root = |promise: &PromiseMember| unsafe { ForeignCellRoot::new(promise.get().0) };
        Self(promises.iter().map(root).collect())
    }

    pub(crate) fn promises(&self) -> Vec<PromiseRef> {
        self.0.iter().map(|root| PromiseRef(root.cell())).collect()
    }
}
