/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The promises that the methods of nodes return, which the Rust bindings make, and settle for this crate.

use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::{ForeignCellRoot, Trace};

use super::trace::WrappableMember;
use crate::bindings_hooks::bindings_hooks;
use crate::stage::ScriptHook;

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
    pub resolve: ScriptHook<fn(PromiseRef)>,
    /// Rejects each of the promises with one DOMException with the name and the message. Can run script.
    pub reject: ScriptHook<fn(&[PromiseRef], name: &str, message: &str)>,
}

pub(crate) fn hooks() -> &'static PromiseHooks {
    &bindings_hooks().promises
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
