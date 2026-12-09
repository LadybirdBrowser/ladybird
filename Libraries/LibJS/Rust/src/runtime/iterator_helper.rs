/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;
use core::ops::Deref;

use libgc_api::Trace;

use crate::gc::class::{GcCell, cast_ref, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::completion::{Completion, ThrowCompletionOr};
use crate::runtime::function_object::FunctionObject;
use crate::runtime::generator_object::{GeneratorObject, GeneratorState, IterationResult};
use crate::runtime::iterator::{IteratorRecord, iterator_close, iterator_close_all};
use crate::runtime::iterator_constructor::{ConcatIterator, ZipIterator};
use crate::runtime::iterator_prototype::{self, FlatMapIterator, WindowsIterator};
use crate::runtime::realm::Realm;

pub const ITERATOR_HELPER_BRAND: &str = "Iterator Helper";

/// The abstract closure an iterator helper runs, and the one it runs for an abrupt completion, with what they capture.
/// The closures are functions of the files whose built-ins create them, and the state that changes as the helper runs
/// lives in cells they capture.
#[derive(Clone, Copy, Trace)]
pub enum IteratorHelperClosure {
    Chunks {
        iterated: Gc<IteratorRecord>,
        chunk_size: u32,
    },
    Concat {
        iterables: Gc<ConcatIterator>,
    },
    Drop {
        iterated: Gc<IteratorRecord>,
        integer_limit: f64,
    },
    Filter {
        iterated: Gc<IteratorRecord>,
        predicate: Gc<FunctionObject>,
    },
    FlatMap {
        iterated: Gc<IteratorRecord>,
        flat_map_iterator: Gc<FlatMapIterator>,
        mapper: Gc<FunctionObject>,
    },
    Map {
        iterated: Gc<IteratorRecord>,
        mapper: Gc<FunctionObject>,
    },
    Take {
        iterated: Gc<IteratorRecord>,
        integer_limit: f64,
    },
    Windows {
        iterated: Gc<IteratorRecord>,
        windows_iterator: Gc<WindowsIterator>,
        window_size: u32,
        allow_partial: bool,
    },
    Zip {
        zip_iterator: Gc<ZipIterator>,
    },
}

impl IteratorHelperClosure {
    fn call(self, vm: &Vm, iterator: &IteratorHelper) -> ThrowCompletionOr<IterationResult> {
        match self {
            Self::Chunks { iterated, chunk_size } => iterator_prototype::chunks_closure(vm, iterated, chunk_size),
            Self::Concat { iterables } => iterables.next(vm, iterator),
            Self::Drop {
                iterated,
                integer_limit,
            } => iterator_prototype::drop_closure(vm, iterator, iterated, integer_limit),
            Self::Filter { iterated, predicate } => {
                iterator_prototype::filter_closure(vm, iterator, iterated, predicate)
            }
            Self::FlatMap {
                iterated,
                flat_map_iterator,
                mapper,
            } => flat_map_iterator.next(vm, iterated, iterator, mapper),
            Self::Map { iterated, mapper } => iterator_prototype::map_closure(vm, iterator, iterated, mapper),
            Self::Take {
                iterated,
                integer_limit,
            } => iterator_prototype::take_closure(vm, iterator, iterated, integer_limit),
            Self::Windows {
                iterated,
                windows_iterator,
                window_size,
                allow_partial,
            } => windows_iterator.next(vm, iterated, window_size, allow_partial),
            Self::Zip { zip_iterator } => zip_iterator.next(vm),
        }
    }
}

#[repr(C)]
#[derive(Trace)]
pub struct IteratorHelper {
    base: GeneratorObject,
    closure: IteratorHelperClosure,
    #[gc(untraced)]
    counter: Cell<f64>,
}

define_cell!(IteratorHelper, Object, extends: [GeneratorObject, Object]);

impl Deref for IteratorHelper {
    type Target = GeneratorObject;

    fn deref(&self) -> &GeneratorObject {
        &self.base
    }
}

impl IteratorHelper {
    pub fn create(vm: &Vm, realm: Gc<Realm>, closure: IteratorHelperClosure) -> Gc<IteratorHelper> {
        let prototype = realm.intrinsics().iterator_helper_prototype();
        let execution_context = vm
            .running_execution_context_if_any()
            .expect("an iterator helper is created by a running built-in")
            .copy();
        realm.create_object(vm, |_| IteratorHelper {
            base: GeneratorObject::new(
                vm,
                Self::CLASS,
                realm,
                Some(prototype),
                execution_context,
                Some(ITERATOR_HELPER_BRAND),
                IteratorHelper::execute,
            ),
            closure,
            counter: Cell::new(0.0),
        })
    }

    /// OPTIMIZATION: The closure already holds [[UnderlyingIterators]]. Only zip can have more than one.
    pub(super) fn close_underlying_iterators(&self, vm: &Vm, completion: Completion) -> ThrowCompletionOr<Value> {
        match self.closure {
            IteratorHelperClosure::Concat { .. } => completion,
            IteratorHelperClosure::Zip { zip_iterator } => {
                iterator_close_all(vm, &zip_iterator.open_iterators(vm), completion)
            }
            IteratorHelperClosure::Chunks { iterated, .. }
            | IteratorHelperClosure::Drop { iterated, .. }
            | IteratorHelperClosure::Filter { iterated, .. }
            | IteratorHelperClosure::FlatMap { iterated, .. }
            | IteratorHelperClosure::Map { iterated, .. }
            | IteratorHelperClosure::Take { iterated, .. }
            | IteratorHelperClosure::Windows { iterated, .. } => iterator_close(vm, &iterated, completion),
        }
        .into_throw_completion_or()
    }

    pub fn counter(&self) -> f64 {
        self.counter.get()
    }

    pub fn increment_counter(&self) {
        self.counter.set(self.counter.get() + 1.0);
    }

    fn execute(generator: &GeneratorObject, vm: &Vm, completion: Completion) -> ThrowCompletionOr<IterationResult> {
        let iterator: &IteratorHelper = cast_ref(generator);
        let result = iterator.execute_closure(vm, completion);
        vm.pop_execution_context();
        result
    }

    fn execute_closure(&self, vm: &Vm, completion: Completion) -> ThrowCompletionOr<IterationResult> {
        if completion.is_abrupt() {
            let abrupt_result = match self.closure {
                IteratorHelperClosure::Chunks { iterated, .. } | IteratorHelperClosure::Windows { iterated, .. }
                    if iterated.done() =>
                {
                    completion.into_throw_completion_or()
                }
                IteratorHelperClosure::Concat { iterables } => iterables.on_abrupt_completion(vm, completion),
                IteratorHelperClosure::FlatMap {
                    iterated,
                    flat_map_iterator,
                    ..
                } => flat_map_iterator.on_abrupt_completion(vm, iterated, completion),
                _ => self.close_underlying_iterators(vm, completion),
            };

            // NB: The helper remains executing while closing its iterators, but completes even if closing throws.
            self.set_generator_state(GeneratorState::Completed);
            return Ok(IterationResult::new(abrupt_result?, true));
        }

        let result_value = self.closure.call(vm, self);

        let result = match result_value {
            Err(throw) => {
                self.set_generator_state(GeneratorState::Completed);
                return Err(throw);
            }
            Ok(result) => result,
        };
        self.set_generator_state(if result.done {
            GeneratorState::Completed
        } else {
            GeneratorState::SuspendedYield
        });

        Ok(result)
    }
}
