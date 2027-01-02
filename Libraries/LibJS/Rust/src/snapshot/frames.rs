/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Functions that are paused: generators, async functions and async generators.
//!
//! The file has where in its code a function goes on, and what it still needs there: its environments, its arguments, and
//! the registers that it reads again. Both the process that saves and the one that loads compile the function from its
//! source, so the registers are the same.

use std::rc::Rc;
use std::sync::Arc;

use libjs_abi::{SuspendKind, register};
use libsnapshot_rust::{Field, Kind, Loader, Refusal, Snapshot, SnapshotField, Wire, Writer};

use super::code::has_layout;
use super::fields::EngineValue;
use super::paused_code::{Content, PausePoint, PausePoints, Scope};
use super::{RealmLoader, RealmWriter, expect};
use crate::bytecode::executable::{Executable, ObjectPropertyIteratorCacheData};
use crate::bytecode::executable_data::EnvironmentLayout;
use crate::gc::defer_gc::DeferGc;
use crate::gc::root::MarkedVec;
use crate::interpreter::execution_context::OwnedExecutionContext;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::environment::{Environment, EnvironmentShape, PrivateEnvironment};
use crate::layout::execution_context::ExecutionContext;
use crate::layout::function_object::FunctionObject;
use crate::layout::value::Value;
use crate::runtime::async_function_driver_wrapper::AsyncFunctionDriverWrapper;
use crate::runtime::async_generator::AsyncGenerator;
use crate::runtime::disposable_resource_stack::DisposableResourceStack;
use crate::runtime::ecmascript_function_object::as_ecmascript_function_object;
use crate::runtime::generator_object::GeneratorObject;
use crate::runtime::native_javascript_backed_function::NativeJavaScriptBackedFunction;
use crate::runtime::object_environment::ObjectEnvironment;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::shared_function_instance_data::SharedFunctionInstanceData;

const WAYS_TO_PAUSE: [SuspendKind; 3] = [SuspendKind::Yield, SuspendKind::YieldIteratorResult, SuspendKind::Await];

/// What a paused function needs to go on, besides its registers and arguments.
#[derive(Snapshot)]
struct Frame {
    #[snapshot("Function")]
    function: Gc<FunctionObject>,
    /// None for the built-in functions, which each realm has with their code.
    #[snapshot("[[ECMAScriptCode]]")]
    code: Option<Gc<SharedFunctionInstanceData>>,
    #[snapshot("where it is paused")]
    place: Option<Place>,
    #[snapshot("this value, if it has one")]
    this_value: Option<Value>,
    #[snapshot("[[NewTarget]]")]
    new_target: Value,
    #[snapshot("LexicalEnvironment")]
    lexical_environment: Option<Gc<Environment>>,
    /// Most frames have the ones of their function, and none of their own.
    #[snapshot("own VariableEnvironment")]
    variable_environment: Option<Gc<Environment>>,
    #[snapshot("own PrivateEnvironment")]
    private_environment: Option<Gc<PrivateEnvironment>>,
    #[snapshot("number of passed arguments")]
    passed_argument_count: u32,
}

#[derive(Snapshot)]
struct Place {
    #[snapshot("offset in the code")]
    offset: u32,
    #[snapshot("paused by")]
    way_to_pause: u8,
}

impl Frame {
    fn of(context: &ExecutionContext) -> Result<Self, &'static str> {
        let function = context.function.get().ok_or("it has no function")?;
        let place = if context.executable.get().is_some() {
            if !context.frame_initialized.get() || !context.is_suspended() {
                return Err("it runs");
            }
            if !context.register(register::EXCEPTION).get().is_empty() {
                return Err("it is about to throw");
            }
            Some(Place {
                offset: context.yield_continuation.get(),
                way_to_pause: context.suspend_kind.get() as u8,
            })
        } else {
            None
        };
        let keeps_variable_environment = context.keeps_variable_environment();
        let keeps_private_environment = context.keeps_private_environment();
        Ok(Self {
            function,
            code: as_ecmascript_function_object(function).map(|function| function.shared_data()),
            place,
            this_value: Some(context.this_value.get()).filter(|value| !value.is_empty()),
            new_target: context.new_target.get(),
            lexical_environment: context.lexical_environment.get(),
            variable_environment: context.variable_environment().filter(|_| keeps_variable_environment),
            private_environment: context.private_environment().filter(|_| keeps_private_environment),
            passed_argument_count: context.passed_argument_count.get(),
        })
    }

    /// Compiles the code that the frame goes on in, if its function has any.
    fn compile(&self, loader: &RealmLoader<'_>) -> Result<Option<Gc<Executable>>, Refusal> {
        if let Some(code) = self.code {
            return loader.code.compile_paused(code).map(Some);
        }
        let Some(function) = self.function.downcast::<NativeJavaScriptBackedFunction>() else {
            return Ok(None);
        };
        let executable = function.bytecode_executable(loader.vm);
        executable
            .map(Some)
            .map_err(|_| Refusal::new("compiling a function runs out of stack"))
    }
}

impl SnapshotField for OwnedExecutionContext {
    fn wire() -> Wire {
        let Wire::Record(mut fields) = Frame::wire() else {
            unreachable!("a frame has more than one field");
        };
        fields.push(Field::new("arguments", Vec::<Value>::wire()));
        fields.push(Field::new("registers", Vec::<EngineValue>::wire()));
        Wire::Record(fields)
    }

    fn write(&self, writer: &mut Writer<'_>) {
        let frame = match Frame::of(self) {
            Ok(frame) => frame,
            Err(why) => return writer.refuse(format!("a paused function that is unusual: {why}")),
        };
        frame.write(writer);
        // NB: Steps that are not written in JavaScript took what they need from their arguments.
        let arguments = if frame.place.is_some() { self.arguments() } else { &[] };
        writer.enter_field("arguments");
        writer.write_unsigned(arguments.len() as u64);
        for argument in arguments {
            argument.get().write(writer);
        }
        writer.enter_field("registers");
        let mut registers = Vec::new();
        if let Some(executable) = self.executable.get() {
            let pause_points = &RealmWriter::of(writer).pause_points;
            match PausedFunction::of(self, Executable::from_head(executable), pause_points, &|_, _| {}) {
                Ok(function) => registers = function.point.registers.clone(),
                Err(why) => writer.refuse(format!("a paused function that is unusual: {why}")),
            }
        }
        writer.write_unsigned(registers.len() as u64);
        for (register, content) in registers {
            let value = EngineValue(self.slots()[register].get());
            match is_left_over(value, content) {
                true => EngineValue(Value::EMPTY).write(writer),
                false => value.write(writer),
            }
        }
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let frame = Frame::read(loader)?;
        let defer_gc = RealmLoader::of(loader).defer_gc;
        let arguments = defer_gc.cover(Vec::<Value>::read(loader)?);
        let registers = defer_gc.cover(Vec::<EngineValue>::read(loader)?);
        let executable = frame.compile(RealmLoader::of(loader))?;
        expect(
            executable.is_some() == frame.place.is_some(),
            "a paused function is not in its code",
        )?;
        let register_count = executable.map_or(0, |executable| executable.registers_and_locals_count());
        let constant_count = executable.map_or(0, |executable| executable.constant_count());
        let argument_count = u32::try_from(arguments.len());
        let argument_count = argument_count.map_err(|_| Refusal::damaged("a function has too many arguments"))?;
        let context = Self::create(register_count, constant_count, argument_count);
        context.set_arguments(&arguments);
        context.function.set(Some(frame.function));
        context.this_value.set(frame.this_value.unwrap_or(Value::EMPTY));
        context.new_target.set(frame.new_target);
        context.lexical_environment.set(frame.lexical_environment);
        context.variable_environment_in_frame.set(frame.variable_environment);
        context.private_environment_in_frame.set(frame.private_environment);
        context.passed_argument_count.set(frame.passed_argument_count);
        let (Some(executable), Some(place)) = (executable, frame.place) else {
            return Ok(context);
        };
        let (registers_and_locals, others) = context.slots().split_at(register_count as usize);
        registers_and_locals.iter().for_each(|slot| slot.set(Value::EMPTY));
        for (slot, &constant) in others.iter().zip(executable.constants()) {
            slot.set(constant);
        }
        let way_to_pause = WAYS_TO_PAUSE.get(usize::from(place.way_to_pause));
        context
            .suspend_kind
            .set(*way_to_pause.ok_or_else(Refusal::unknown_choice)?);
        context.executable.set(Some(Executable::head(executable)));
        context.yield_continuation.set(place.offset);
        context.program_counter.set(place.offset);
        context.frame_initialized.set(true);
        let pause_points = &RealmLoader::of(loader).pause_points;
        let point = pause_points.find(&executable, place.offset, context.suspend_kind.get());
        let point = point.ok_or_else(|| Refusal::damaged("a function is paused where its code does not pause"))?;
        expect(
            registers.len() == point.registers.len(),
            "a paused function has more or fewer registers than its code reads",
        )?;
        for (&(register, content), &value) in point.registers.iter().zip(registers.iter()) {
            expect(
                !is_left_over(value, content),
                "a paused function has something in a register that its code does not read",
            )?;
            registers_and_locals[register].set(value.0);
        }
        Ok(context)
    }
}

/// Empties the registers that paused functions never read again, as loading them does, so that what only those hold is
/// garbage.
pub(super) fn empty_registers_that_paused_functions_never_read_again(
    defer_gc: &DeferGc<'_>,
    cells: impl Iterator<Item = Gc<CellHeader>>,
) {
    let pause_points = PausePoints::new(defer_gc);
    let empty = |context: &ExecutionContext| {
        let Some(executable) = context.executable.get().map(Executable::from_head) else {
            return;
        };
        let is_about_to_throw = !context.register(register::EXCEPTION).get().is_empty();
        if !context.frame_initialized.get() || !context.is_suspended() || is_about_to_throw {
            return;
        }
        let (offset, paused_by) = (context.yield_continuation.get(), context.suspend_kind.get());
        let Some(point) = pause_points.find(&executable, offset, paused_by) else {
            return;
        };
        let registers_and_locals = &context.slots()[..executable.registers_and_locals_count() as usize];
        for (register, slot) in registers_and_locals.iter().enumerate() {
            if !point.registers.iter().any(|&(needed, _)| needed == register) {
                slot.set(Value::EMPTY);
            }
        }
    };
    for cell in cells {
        if let Some(generator) = cell.downcast::<GeneratorObject>() {
            generator.with_paused_function(empty);
        } else if let Some(generator) = cell.downcast::<AsyncGenerator>() {
            generator.with_paused_function(empty);
        } else if let Some(function) = cell.downcast::<AsyncFunctionDriverWrapper>() {
            function.with_paused_function(empty);
        }
    }
}

/// Whether the value is from another way through the code than those that read the register next.
fn is_left_over(value: EngineValue, content: Content) -> bool {
    content == Content::Unknown && value.cell_of_engine().is_some()
}

/// Compares a paused function with what its code can have left behind. For that, all cells need to have their state.
pub fn check_paused_function(
    context: Option<&ExecutionContext>,
    is_suspended: bool,
    loader: &Loader<'_>,
) -> Result<(), Refusal> {
    let Some(context) = context else {
        return expect(!is_suspended, "a function is paused and has nothing to go on with");
    };
    let Some(executable) = context.executable.get().map(Executable::from_head) else {
        return Ok(());
    };
    let RealmLoader { code, pause_points, .. } = RealmLoader::of(loader);
    let adopt_layout = |environment: &Environment, layout: &Arc<_>| code.adopt_layout(environment, layout);
    let function = PausedFunction::of(context, executable, pause_points, &adopt_layout).map_err(Refusal::damaged)?;
    expect(
        function.code.executable() == Some(executable),
        "a paused function goes on in the code of another",
    )
}

/// A function that is paused in its code, for which everything is where the code expects it.
struct PausedFunction<'a> {
    function: Gc<FunctionObject>,
    code: Gc<SharedFunctionInstanceData>,
    executable: Gc<Executable>,
    point: Rc<PausePoint>,
    /// As for compare_environments().
    adopt_layout: &'a dyn Fn(&Environment, &Arc<EnvironmentLayout>),
}

impl<'a> PausedFunction<'a> {
    fn of(
        context: &ExecutionContext,
        executable: Gc<Executable>,
        pause_points: &PausePoints<'_>,
        adopt_layout: &'a dyn Fn(&Environment, &Arc<EnvironmentLayout>),
    ) -> Result<Self, &'static str> {
        let function = context.function.get().ok_or("it has no function")?;
        let code = as_ecmascript_function_object(function).map(|function| function.shared_data());
        let built_in = || function.downcast::<NativeJavaScriptBackedFunction>();
        let code = code.or_else(|| built_in().map(|function| function.shared_data()));
        let (offset, paused_by) = (context.yield_continuation.get(), context.suspend_kind.get());
        let paused = Self {
            function,
            code: code.ok_or("it has no code")?,
            executable,
            point: pause_points
                .find(&executable, offset, paused_by)
                .ok_or("its code does not pause there")?,
            adopt_layout,
        };
        paused.check(context)?;
        Ok(paused)
    }

    fn check(&self, context: &ExecutionContext) -> Result<(), &'static str> {
        let argument_count = context.argument_count.get();
        if argument_count < self.executable.number_of_arguments()
            || argument_count < context.passed_argument_count.get()
        {
            return Err("it has fewer arguments than its code reads");
        }
        let is_in = |environment: Option<Gc<Environment>>, content| match content {
            Content::Environment(scope) => environment.is_some_and(|it| self.is_scope(it, scope)),
            _ => false,
        };
        let is_in_its_environments = is_in(context.lexical_environment.get(), self.point.lexical_environment)
            && (!context.keeps_variable_environment()
                || is_in(context.variable_environment(), self.point.variable_environment));
        if !is_in_its_environments {
            return Err("it is in another environment than its code makes");
        }
        let has_what_its_code_put_there = |&(register, content): &(usize, Content)| {
            self.is_content(EngineValue(context.slots()[register].get()), content)
        };
        match self.point.registers.iter().all(has_what_its_code_put_there) {
            true => Ok(()),
            false => Err("a register has something else than its code puts there"),
        }
    }

    fn is_content(&self, value: EngineValue, content: Content) -> bool {
        let cell = value.cell_of_engine();
        let environment = || cell.and_then(|cell| cell.downcast::<Environment>());
        match content {
            Content::Value => cell.is_none(),
            Content::Environment(scope) => environment().is_some_and(|it| self.is_scope(it, scope)),
            Content::ResolvedBinding => value.0.is_null() || environment().is_some(),
            Content::KeysOfForInLoop => {
                cell.is_some_and(|cell| cell.downcast::<ObjectPropertyIteratorCacheData>().is_some())
            }
            Content::DisposableResources => {
                cell.is_some_and(|cell| cell.downcast::<DisposableResourceStack>().is_some())
            }
            Content::Unknown => true,
        }
    }

    /// Whether the environment is one that the code makes there, inside of those that it makes that one in.
    fn is_scope(&self, mut environment: Gc<Environment>, mut scope: usize) -> bool {
        loop {
            let (is_it, outer) = match self.point.scopes[scope] {
                Scope::AtStart => return self.is_scope_at_start(environment),
                Scope::Declarative { layout, outer } => (
                    self.has_shape(&environment, self.executable.environment_shape(layout)),
                    outer,
                ),
                Scope::With { outer } => {
                    let of_object = environment.downcast::<ObjectEnvironment>();
                    (of_object.is_some_and(|it| it.is_with_environment()), outer)
                }
            };
            match environment.outer.get().filter(|_| is_it) {
                Some(next) => (environment, scope) = (next, outer),
                None => return false,
            }
        }
    }

    fn has_shape(&self, environment: &Environment, expected: Option<Gc<EnvironmentShape>>) -> bool {
        let expected = expected.as_ref().map(|shape| &shape.storage);
        if !has_layout(environment, expected) {
            return false;
        }
        if let (Some(layout), Some(shape)) = (expected, environment.shape.get())
            && !Arc::ptr_eq(layout, &shape.storage)
        {
            (self.adopt_layout)(environment, layout);
        }
        true
    }

    fn is_scope_at_start(&self, environment: Gc<Environment>) -> bool {
        let mut around = Some(environment);
        if self.code.function_environment_needed() {
            if !self.has_shape(&environment, self.code.function_environment_shape()) {
                return false;
            }
            around = environment.outer.get();
        }
        // NB: Built-in functions use no variables of the code around them.
        as_ecmascript_function_object(self.function).is_none_or(|function| function.environment() == around)
    }
}

/// The keys that a `for`-`in` loop goes through. The loop itself knows how many of them it has seen.
// SAFETY: make_keys_of_for_in_loop() makes a whole cell.
unsafe impl Snapshot for ObjectPropertyIteratorCacheData {
    const KIND: &'static str = "KeysOfForInLoop";

    fn fields(fields: &mut Vec<Field>) {
        fields.push(Field::new("keys", Vec::<PropertyKey>::wire()));
    }

    fn write_state(&self, writer: &mut Writer<'_>) {
        let indices = (0..self.indexed_property_count()).map(PropertyKey::from);
        let names = (0..self.property_count()).map(|index| self.property(index));
        writer.enter_field("keys");
        writer.write_unsigned((indices.len() + names.len()) as u64);
        for key in indices.chain(names) {
            key.write(writer);
        }
    }

    unsafe fn read_state(this: *mut Self, loader: &mut Loader<'_>) -> Result<(), Refusal> {
        let keys = Box::<[PropertyKey]>::read(loader)?;
        let defer_gc = RealmLoader::of(loader).defer_gc;
        // SAFETY: The caller passes a whole cell that nothing else uses.
        unsafe { (*this).set_keys(defer_gc, keys) };
        Ok(())
    }

    fn after_load(&self, _: &mut Loader<'_>) -> Result<(), Refusal> {
        Ok(())
    }
}

pub const KEYS_OF_FOR_IN_LOOP: Kind = Kind::of::<ObjectPropertyIteratorCacheData>(|loader| {
    let vm = RealmLoader::of(loader).vm;
    let keys = ObjectPropertyIteratorCacheData::create(vm, &MarkedVec::new(vm));
    Ok(keys.as_non_null().cast())
});
