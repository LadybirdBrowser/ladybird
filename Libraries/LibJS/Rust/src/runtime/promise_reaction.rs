/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgc_api::Trace;

use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::member::{Member, NullableMember};
use crate::layout::value::Value;
use crate::runtime::async_function_driver_wrapper::AsyncFunctionDriverWrapper;
use crate::runtime::async_generator::AsyncGenerator;
use crate::runtime::job_callback::JobCallback;
use crate::runtime::promise_capability::PromiseCapability;
use crate::runtime::promise_jobs::{PromiseJob, PromiseJobAndRealm, create_promise_reaction_job};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Trace)]
pub enum PromiseReactionType {
    Fulfill,
    Reject,
}

/// The [[Handler]]s of the fulfill reaction and the reject reaction of one PerformPromiseThen.
#[derive(Trace)]
pub enum PromiseReactionHandlers {
    JobCallbacks {
        on_fulfilled: NullableMember<JobCallback>,
        on_rejected: NullableMember<JobCallback>,
    },
    AsyncFunctionAwait(Member<AsyncFunctionDriverWrapper>),
    AsyncGeneratorAwait(Member<AsyncGenerator>),
}

impl PromiseReactionHandlers {
    pub fn job(
        &self,
        vm: &Vm,
        capability: Option<Gc<PromiseCapability>>,
        reaction_type: PromiseReactionType,
        argument: Value,
    ) -> PromiseJobAndRealm {
        let fulfilled = reaction_type == PromiseReactionType::Fulfill;
        match self {
            PromiseReactionHandlers::JobCallbacks {
                on_fulfilled,
                on_rejected,
            } => {
                let handler = if fulfilled {
                    on_fulfilled.get()
                } else {
                    on_rejected.get()
                };
                create_promise_reaction_job(vm, capability, handler, reaction_type, argument)
            }
            // NB: The handlers of an Await are functions of the realm that the function or generator awaits in.
            PromiseReactionHandlers::AsyncFunctionAwait(driver) => PromiseJobAndRealm {
                job: PromiseJob::ResumeAsyncFunction {
                    driver: driver.get(),
                    value: argument,
                    fulfilled,
                },
                realm: driver.get().realm(),
            },
            PromiseReactionHandlers::AsyncGeneratorAwait(generator) => PromiseJobAndRealm {
                job: PromiseJob::ResumeAsyncGenerator {
                    generator: generator.get(),
                    value: argument,
                    fulfilled,
                },
                realm: generator.get().realm_of_context(),
            },
        }
    }
}

/// The onFulfilled and onRejected of a PerformPromiseThen.
pub enum ThenFunctions {
    Values {
        on_fulfilled: Value,
        on_rejected: Value,
    },
    /// OPTIMIZATION: No script can reach the functions of an Await, so they are not created.
    OfAwait(PromiseReactionHandlers),
}

// 27.2.1.2 PromiseReaction Records, https://tc39.es/ecma262/#sec-promisereaction-records
/// The fulfill reaction and the reject reaction of one PerformPromiseThen, which have the same [[Capability]].
#[repr(C, align(8))]
#[derive(Trace)]
pub struct PromiseReaction {
    header: CellHeader,
    capability: NullableMember<PromiseCapability>,
    handlers: PromiseReactionHandlers,
    /// The reactions that follow these in the list of a pending promise.
    next: NullableMember<PromiseReaction>,
}

const _: () = assert!(size_of::<PromiseReaction>() == 32);

define_cell!(PromiseReaction, Other);

impl PromiseReaction {
    pub fn create(
        vm: &Vm,
        capability: Option<Gc<PromiseCapability>>,
        handlers: PromiseReactionHandlers,
    ) -> Gc<PromiseReaction> {
        vm.heap().allocate(|_| PromiseReaction {
            header: CellHeader::for_class(Self::CLASS),
            capability: NullableMember::new(capability),
            handlers,
            next: NullableMember::null(),
        })
    }

    pub fn job(&self, vm: &Vm, reaction_type: PromiseReactionType, argument: Value) -> PromiseJobAndRealm {
        self.handlers.job(vm, self.capability.get(), reaction_type, argument)
    }

    pub fn next(&self) -> Option<Gc<PromiseReaction>> {
        self.next.get()
    }

    pub fn set_next(&self, next: Option<Gc<PromiseReaction>>) {
        self.next.set(next);
    }
}
