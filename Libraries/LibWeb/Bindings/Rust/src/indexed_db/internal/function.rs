/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! GC::Function as the C++ implementation used it: steps that run later, which keep their captures alive until then.

use core::any::Any;
use core::ffi::c_void;
use core::marker::PhantomData;
use core::ptr::NonNull;

use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, Trace, Value, Visitor, Vm};

use libwebcommon_rust::indexed_db::backend::OperationResult;

use crate::bindings::WebIdlResult;
use crate::bindings::promise::{TaskSource, queue_a_task_with_cell};

trait Steps: Trace {
    /// Takes the argument, an Option<A>, and runs the steps with it.
    fn call(&self, vm: &Vm, argument: &mut dyn Any);
}

struct CapturedSteps<C, A> {
    captures: C,
    steps: fn(&Vm, &C, A),
}

// SAFETY: The steps are a plain function, which holds no cells.
unsafe impl<C: Trace, A> Trace for CapturedSteps<C, A> {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.captures.trace(visitor);
    }
}

impl<C: Trace, A: 'static> Steps for CapturedSteps<C, A> {
    fn call(&self, vm: &Vm, argument: &mut dyn Any) {
        let argument = argument
            .downcast_mut::<Option<A>>()
            .and_then(Option::take)
            .expect("a function is called with an argument of its type");
        (self.steps)(vm, &self.captures, argument);
    }
}

pub(crate) struct FunctionCell(Box<dyn Steps>);

// SAFETY: The captures of the steps are all the cells this reaches.
unsafe impl Trace for FunctionCell {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.0.trace(visitor);
    }
}

static FUNCTION_CLASS: EmbedderClass<FunctionCell> = EmbedderClass::new("IndexedDBFunction");

impl EmbedderValue for FunctionCell {
    const CLASS: &'static EmbedderClass<Self> = &FUNCTION_CLASS;
}

/// A GC::Function<void(A)>.
pub(crate) struct FunctionWith<A> {
    cell: Gc<EmbedderCell<FunctionCell>>,
    _argument: PhantomData<fn(A)>,
}

impl<A> Clone for FunctionWith<A> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<A> Copy for FunctionWith<A> {}

// SAFETY: The cell is all the function reaches.
unsafe impl<A> Trace for FunctionWith<A> {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.cell.trace(visitor);
    }
}

/// A GC::Function<void()>.
pub(crate) type Function = FunctionWith<()>;

/// GC::create_function(), with captures that the function keeps alive.
pub(crate) fn create_function_with<A: 'static, C: Trace + 'static>(
    vm: &Vm,
    captures: C,
    steps: fn(&Vm, &C, A),
) -> FunctionWith<A> {
    let cell = FUNCTION_CLASS.allocate(vm, |_| {
        let steps: Box<dyn Steps> = Box::new(CapturedSteps { captures, steps });
        FunctionCell(steps)
    });
    FunctionWith {
        cell,
        _argument: PhantomData,
    }
}

pub(crate) fn create_function<C: Trace + 'static>(vm: &Vm, captures: C, steps: fn(&Vm, &C, ())) -> Function {
    create_function_with(vm, captures, steps)
}

impl<A: 'static> FunctionWith<A> {
    pub(crate) fn call(self, vm: &Vm, argument: A) {
        let mut argument = Some(argument);
        self.cell.0.call(vm, &mut argument);
        // NB: The function keeps its captures alive while it runs.
        core::hint::black_box(self.cell);
    }
}

pub(crate) fn call_function(vm: &Vm, function: Function) {
    function.call(vm, ());
}

/// A value that holds no cells, for the captures of a function: keys and plain data.
#[derive(Clone)]
pub(crate) struct NoCells<T>(pub(crate) T);

// SAFETY: The value holds no cells.
unsafe impl<T> Trace for NoCells<T> {
    fn trace(&self, _: &mut Visitor) {}
}

impl Function {
    /// Queues a task on the task source that calls the function, which the task keeps alive until then.
    pub(crate) fn queue_a_task(self, task_source: TaskSource) {
        unsafe extern "C" fn run(cell: *mut c_void) {
            // SAFETY: The task passes the live cell of the function.
            let cell = unsafe { Gc::from_non_null(NonNull::new_unchecked(cell.cast::<EmbedderCell<FunctionCell>>())) };
            let function = Function {
                cell,
                _argument: PhantomData,
            };
            function.call(Vm::of_this_thread(), ());
        }
        // SAFETY: The cell is live, and is the one that the steps take.
        unsafe { queue_a_task_with_cell(task_source, self.cell.as_ptr().cast(), run) };
    }
}

trait ConversionSteps: Trace {
    fn call(&self, vm: &Vm, result: OperationResult) -> WebIdlResult<Value>;
}

struct CapturedConversion<C> {
    captures: C,
    steps: fn(&Vm, &C, OperationResult) -> WebIdlResult<Value>,
}

// SAFETY: The steps are a plain function, which holds no cells.
unsafe impl<C: Trace> Trace for CapturedConversion<C> {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.captures.trace(visitor);
    }
}

impl<C: Trace> ConversionSteps for CapturedConversion<C> {
    fn call(&self, vm: &Vm, result: OperationResult) -> WebIdlResult<Value> {
        (self.steps)(vm, &self.captures, result)
    }
}

pub(crate) struct ConversionCell(Box<dyn ConversionSteps>);

// SAFETY: The captures of the steps are all the cells this reaches.
unsafe impl Trace for ConversionCell {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.0.trace(visitor);
    }
}

static CONVERSION_CLASS: EmbedderClass<ConversionCell> = EmbedderClass::new("IndexedDBConversion");

impl EmbedderValue for ConversionCell {
    const CLASS: &'static EmbedderClass<Self> = &CONVERSION_CLASS;
}

/// What turns the result that the backend sent for an operation into the request's result, in the request's realm:
/// deserializing values, and converting keys to values.
pub(crate) type Conversion = Gc<EmbedderCell<ConversionCell>>;

pub(crate) fn create_conversion<C: Trace + 'static>(
    vm: &Vm,
    captures: C,
    steps: fn(&Vm, &C, OperationResult) -> WebIdlResult<Value>,
) -> Conversion {
    CONVERSION_CLASS.allocate(vm, |_| {
        let steps: Box<dyn ConversionSteps> = Box::new(CapturedConversion { captures, steps });
        ConversionCell(steps)
    })
}

pub(crate) fn convert_result(vm: &Vm, conversion: Conversion, result: OperationResult) -> WebIdlResult<Value> {
    let value = conversion.0.call(vm, result);
    // NB: The conversion keeps its captures alive while it runs.
    core::hint::black_box(conversion);
    value
}
