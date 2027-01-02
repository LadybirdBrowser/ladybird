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
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::job_callback::JobCallback;
use crate::runtime::promise::Promise;
use crate::runtime::promise_capability::{IntrinsicPromiseCapability, PromiseCapability};
use crate::runtime::promise_combinator::PromiseCombinator;
use crate::runtime::promise_jobs::{PromiseJob, PromiseJobAndRealm, create_promise_reaction_job};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Trace)]
pub enum PromiseReactionType {
    Fulfill,
    Reject,
}

/// The capability of a reaction fits in one pointer. For %Promise% its resolving functions are
/// unobservable, so the result promise itself is enough. A custom species needs the full record.
#[derive(Clone, Copy, Trace)]
pub struct ReactionCapability(Gc<CellHeader>);

impl ReactionCapability {
    pub(super) fn intrinsic(promise: Gc<Promise>) -> Self {
        Self(promise.upcast())
    }

    pub(super) fn explicit(capability: Gc<PromiseCapability>) -> Self {
        Self(capability.upcast())
    }

    pub(super) fn call_resolve(self, vm: &Vm, resolution: Value) -> ThrowCompletionOr<Value> {
        match self.0.downcast::<Promise>() {
            Some(promise) => IntrinsicPromiseCapability::from_promise(promise).call_resolve(vm, resolution),
            None => self.as_explicit().call_resolve(vm, resolution),
        }
    }

    pub(super) fn call_reject(self, vm: &Vm, reason: Value) -> ThrowCompletionOr<Value> {
        match self.0.downcast::<Promise>() {
            Some(promise) => IntrinsicPromiseCapability::from_promise(promise).call_reject(vm, reason),
            None => self.as_explicit().call_reject(vm, reason),
        }
    }

    fn as_explicit(self) -> Gc<PromiseCapability> {
        self.0
            .downcast()
            .expect("a reaction carries a promise or its capability")
    }
}

/// The [[Handler]]s of the fulfill reaction and the reject reaction of one PerformPromiseThen.
#[derive(Trace)]
pub enum PromiseReactionHandlers {
    JobCallbacks {
        capability: NullableMember<CellHeader>,
        on_fulfilled: NullableMember<JobCallback>,
        on_rejected: NullableMember<JobCallback>,
    },
    FinallyContinuation {
        result: Member<Promise>,
        reaction_type: PromiseReactionType,
        value: Value,
    },
    Combinator {
        state: Member<PromiseCombinator>,
        index: u32,
    },
    AsyncFunctionAwait(Member<AsyncFunctionDriverWrapper>),
    AsyncGeneratorAwait(Member<AsyncGenerator>),
}

impl PromiseReactionHandlers {
    pub(super) fn job_callbacks(
        capability: Option<ReactionCapability>,
        on_fulfilled: Option<Gc<JobCallback>>,
        on_rejected: Option<Gc<JobCallback>>,
    ) -> Self {
        Self::JobCallbacks {
            capability: NullableMember::new(capability.map(|capability| capability.0)),
            on_fulfilled: NullableMember::new(on_fulfilled),
            on_rejected: NullableMember::new(on_rejected),
        }
    }

    #[inline(always)]
    pub fn job(&self, vm: &Vm, reaction_type: PromiseReactionType, argument: Value) -> PromiseJobAndRealm {
        let fulfilled = reaction_type == PromiseReactionType::Fulfill;
        match self {
            PromiseReactionHandlers::JobCallbacks {
                capability,
                on_fulfilled,
                on_rejected,
            } => {
                let handler = if fulfilled {
                    on_fulfilled.get()
                } else {
                    on_rejected.get()
                };
                create_promise_reaction_job(
                    vm,
                    capability.get().map(ReactionCapability),
                    handler,
                    reaction_type,
                    argument,
                )
            }
            PromiseReactionHandlers::FinallyContinuation {
                result,
                reaction_type: original,
                value,
            } => PromiseJobAndRealm {
                job: PromiseJob::Reaction {
                    capability: Some(ReactionCapability::intrinsic(result.get())),
                    handler: None,
                    reaction_type: if fulfilled {
                        *original
                    } else {
                        PromiseReactionType::Reject
                    },
                    argument: if fulfilled { *value } else { argument },
                },
                realm: fulfilled.then(|| result.get().shape().realm()),
            },
            PromiseReactionHandlers::Combinator { state, index } => PromiseJobAndRealm {
                job: PromiseJob::Combinator {
                    state: state.get(),
                    index: *index,
                    reaction_type,
                    argument,
                },
                realm: Some(state.get().realm()),
            },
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

// 27.2.1.2 PromiseReaction Records, https://tc39.es/ecma262/#sec-promisereaction-records
/// The fulfill reaction and the reject reaction of one PerformPromiseThen, which have the same [[Capability]].
#[repr(C, align(8))]
#[derive(Trace)]
pub struct PromiseReaction {
    header: CellHeader,
    /// The reactions that follow these in the list of a pending promise.
    next: NullableMember<PromiseReaction>,
    handlers: PromiseReactionHandlers,
}

const _: () = assert!(size_of::<PromiseReaction>() == 32);

define_cell!(PromiseReaction, Other);

impl PromiseReaction {
    pub fn create(
        vm: &Vm,
        handlers: PromiseReactionHandlers,
        next: Option<Gc<PromiseReaction>>,
    ) -> Gc<PromiseReaction> {
        vm.heap().allocate(|_| PromiseReaction {
            header: CellHeader::for_class(Self::CLASS),
            next: NullableMember::new(next),
            handlers,
        })
    }

    // 27.2.1.8 TriggerPromiseReactions ( reactions, argument ), https://tc39.es/ecma262/#sec-triggerpromisereactions
    pub fn trigger(vm: &Vm, mut first: Gc<Self>, reaction_type: PromiseReactionType, argument: Value) {
        // NB: Reactions are prepended. Reverse the list to enqueue jobs in registration order.
        let mut earlier = first.next.take();
        while let Some(reaction) = earlier {
            earlier = reaction.next.get();
            reaction.next.set(Some(first));
            first = reaction;
        }

        let mut reactions = Some(first);
        // 1. For each element reaction of reactions, do
        while let Some(reaction) = reactions {
            reactions = reaction.next.get();

            // a. Let job be NewPromiseReactionJob(reaction, argument).
            let job = reaction.handlers.job(vm, reaction_type, argument);

            // b. Perform HostEnqueuePromiseJob(job.[[Job]], job.[[Realm]]).
            vm.host_enqueue_promise_job()(vm, job.job, job.realm);
        }

        // 2. Return unused.
    }
}
