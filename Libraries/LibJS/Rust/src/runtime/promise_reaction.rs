/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgc_api::Trace;

use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::member::NullableMember;
use crate::runtime::job_callback::JobCallback;
use crate::runtime::promise_capability::PromiseCapability;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Trace)]
pub enum PromiseReactionType {
    Fulfill,
    Reject,
}

// 27.2.1.2 PromiseReaction Records, https://tc39.es/ecma262/#sec-promisereaction-records
/// The fulfill reaction and the reject reaction of one PerformPromiseThen, which have the same [[Capability]].
#[repr(C, align(8))]
#[derive(Trace)]
pub struct PromiseReaction {
    header: CellHeader,
    capability: NullableMember<PromiseCapability>,
    on_fulfilled: NullableMember<JobCallback>,
    on_rejected: NullableMember<JobCallback>,
    /// The reactions that follow these in the list of a pending promise.
    next: NullableMember<PromiseReaction>,
}

const _: () = assert!(size_of::<PromiseReaction>() == 32);

define_cell!(PromiseReaction, Other);

impl PromiseReaction {
    pub fn create(
        vm: &Vm,
        capability: Option<Gc<PromiseCapability>>,
        on_fulfilled: Option<Gc<JobCallback>>,
        on_rejected: Option<Gc<JobCallback>>,
    ) -> Gc<PromiseReaction> {
        vm.heap().allocate(|_| PromiseReaction {
            header: CellHeader::for_class(Self::CLASS),
            capability: NullableMember::new(capability),
            on_fulfilled: NullableMember::new(on_fulfilled),
            on_rejected: NullableMember::new(on_rejected),
            next: NullableMember::null(),
        })
    }

    pub fn capability(&self) -> Option<Gc<PromiseCapability>> {
        self.capability.get()
    }

    /// The [[Handler]] of the reaction of `reaction_type`.
    pub fn handler(&self, reaction_type: PromiseReactionType) -> Option<Gc<JobCallback>> {
        match reaction_type {
            PromiseReactionType::Fulfill => self.on_fulfilled.get(),
            PromiseReactionType::Reject => self.on_rejected.get(),
        }
    }

    pub fn next(&self) -> Option<Gc<PromiseReaction>> {
        self.next.get()
    }

    pub fn set_next(&self, next: Option<Gc<PromiseReaction>>) {
        self.next.set(next);
    }
}
