/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The `jit` object that test-js (and js with --expose-jit-testing) define on the global object, so that tests can
//! compile functions at the points they choose and check that compiled code ran, exited or was discarded:
//!
//! - `jit.enabled`: whether the JIT is on (it is, unless LIBJS_JIT=off). With it off, functions are never compiled and
//!   every function below answers as if the JIT never got to them.
//! - `jit.forcesExits`: whether compiled code exits at random checks (LIBJS_JIT=stress-exits), so that it may run in
//!   the interpreter at any point. These exits are not counted.
//! - `jit.forcesDiscards`: whether compiled code is discarded at random checks (LIBJS_JIT=stress-invalidate), so that
//!   functions may stop being compiled at any point. These discards are counted.
//! - `jit.inlines`: whether compiled code may inline the functions it calls (it may, unless LIBJS_JIT=inline-depth=0).
//! - `jit.prepare(f)`: the interpreter collects feedback for `f` from now on, and `f` is only compiled by
//!   `jit.compile(f)`, never on its own.
//! - `jit.feedback(f)`: the feedback the interpreter collected for `f` (see `feedback_dump::describe_feedback()`), or
//!   undefined if it collected none.
//! - `jit.compile(f)`: compiles `f` right away from the feedback it has. Returns whether `f` has JIT code afterwards.
//!   With the JIT off, it only compiles the bytecode of `f`, if `f` has none.
//! - `jit.isCompiled(f)`: whether new calls of `f` run in compiled code.
//! - `jit.discard(f)`: drops the code of `f`; it may be compiled again.
//! - `jit.neverCompile(f)`: `f` runs in the interpreter for good.
//! - `jit.exitCount(f)`: how often the current code of `f` exited to the interpreter.
//! - `jit.exitSites(f)`: the places where compiled code exited while running `f` (also inlined into other functions),
//!   as strings like "Overflow@24" (the exit kind and the bytecode offset), which recompiles no longer speculate at.
//! - `jit.discardCount(f)`: how often the code of `f` was discarded.
//! - `jit.inCompiledCode()`: whether the function calling it runs in compiled code as the compiled function itself
//!   (calls from callees inlined into compiled code answer false).
//! - `jit.helperDeclineCount()`: how often a runtime helper that takes the steps of a builtin where they run no code
//!   declined, so that JIT code called the builtin, in this VM so far. Only the helpers that decline through
//!   `declined()` in helper_calls.rs count; other helpers decline without counting.
//! - `jit.attachDebugger(onPause)`: attaches a debugger, which continues after each pause. First, it calls `onPause`, if
//!   that is given, with the paused frames from the innermost out, each as an object with the name of its `function` and
//!   its `variables`, an object with those that are initialized. `onPause` may return an array of pairs of the index of
//!   a frame and source text, which the debugger then evaluates in the frame, where it can assign variables.
//! - `jit.detachDebugger()`: detaches the debugger again. Throws while execution is paused.

use super::code::CompileState;
use super::feedback_dump::describe_feedback;
use super::tier_up;
use crate::debugger::{PauseInfo, ResumeMode, UpdateOriginalBindings};
use crate::gc::root::{CellRoot, MarkedVec};
use crate::interpreter::vm::Vm;
use crate::jit::InterpreterTier;
use crate::jit_hints::RefusalReason;
use crate::layout::cell::Gc;
use crate::layout::function_object::EcmascriptFunctionObject;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::layout_forward::RawNativeFunctionPointer;
use crate::runtime::abstract_operations::{call, length_of_array_like};
use crate::runtime::array::Array;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::ecmascript_function_object::as_ecmascript_function_object;
use crate::runtime::error::ErrorKind;
use crate::runtime::native_function::raw_native;
use crate::runtime::property_attributes::{Attribute, DEFAULT_ATTRIBUTES, PropertyAttributes};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::utf16::Utf16View;
use ak::Utf16FlyString;

const FUNCTIONS: &[(&str, RawNativeFunctionPointer, i32)] = &[
    ("prepare", raw_native!(prepare), 1),
    ("feedback", raw_native!(feedback), 1),
    ("compile", raw_native!(compile), 1),
    ("isCompiled", raw_native!(is_compiled), 1),
    ("discard", raw_native!(discard), 1),
    ("neverCompile", raw_native!(never_compile), 1),
    ("exitCount", raw_native!(exit_count), 1),
    ("exitSites", raw_native!(exit_sites), 1),
    ("discardCount", raw_native!(discard_count), 1),
    ("inCompiledCode", raw_native!(in_compiled_code), 0),
    ("helperDeclineCount", raw_native!(helper_decline_count), 0),
    ("attachDebugger", raw_native!(attach_debugger), 1),
    ("detachDebugger", raw_native!(detach_debugger), 0),
];

fn key(name: &str) -> PropertyKey {
    PropertyKey::from(Utf16FlyString::from_utf8(name))
}

/// Defines the `jit` object on `global`.
pub fn define_jit_testing_object(vm: &Vm, realm: Gc<Realm>, global: &Object) {
    let jit = Object::create(vm, realm, Some(realm.intrinsics().object_prototype(vm)));
    let attributes = PropertyAttributes::new(Attribute::CONFIGURABLE | Attribute::WRITABLE);
    jit.define_direct_property(
        vm,
        &key("enabled"),
        Value::from_bool(vm.jit.options.enabled),
        attributes,
    );
    jit.define_direct_property(
        vm,
        &key("forcesExits"),
        Value::from_bool(vm.jit.options.stress_exits != 0),
        attributes,
    );
    jit.define_direct_property(
        vm,
        &key("forcesDiscards"),
        Value::from_bool(vm.jit.options.stress_invalidate != 0),
        attributes,
    );
    jit.define_direct_property(
        vm,
        &key("inlines"),
        Value::from_bool(vm.jit.options.inline_depth != 0),
        attributes,
    );
    for (name, function, length) in FUNCTIONS {
        jit.define_native_function(vm, realm, &key(name), *function, *length, attributes, None);
    }
    global.define_direct_property(vm, &key("jit"), Value::from_object(jit), attributes);
}

/// The ECMAScript function in argument 0.
fn function_argument(vm: &Vm) -> ThrowCompletionOr<Gc<EcmascriptFunctionObject>> {
    let argument = vm.argument(0);
    if argument.is_object()
        && let Some(function) = as_ecmascript_function_object(argument.as_object())
    {
        return Ok(function);
    }
    vm.throw_completion_with_message(ErrorKind::TypeError, "Not an ECMAScript function".into())
}

fn prepare(vm: &Vm) -> ThrowCompletionOr<Value> {
    let function = function_argument(vm)?;
    if !vm.jit.options.collects_feedback() {
        return Ok(Value::UNDEFINED);
    }
    let executable = function.compiled_executable(vm)?;
    if executable.jit_compile_state() == CompileState::Refused {
        return Ok(Value::UNDEFINED);
    }
    executable.set_interpreter_tier(InterpreterTier::Profiling);
    super::hints::replace_profiling_budget(&executable, i32::MAX);
    Ok(Value::UNDEFINED)
}

fn feedback(vm: &Vm) -> ThrowCompletionOr<Value> {
    let function = function_argument(vm)?;
    let description = function
        .bytecode_executable()
        .and_then(|executable| describe_feedback(&executable));
    Ok(description.map_or(Value::UNDEFINED, |description| Value::from_utf8(vm, &description)))
}

fn compile(vm: &Vm) -> ThrowCompletionOr<Value> {
    let function = function_argument(vm)?;
    if !vm.jit.options.enabled {
        function.compiled_executable(vm)?;
    }
    Ok(Value::from_bool(tier_up::compile_now(vm, function)))
}

fn is_compiled(vm: &Vm) -> ThrowCompletionOr<Value> {
    let function = function_argument(vm)?;
    let compiled = function
        .bytecode_executable()
        .is_some_and(|executable| executable.jit_compile_state() == CompileState::Installed);
    Ok(Value::from_bool(compiled))
}

fn discard(vm: &Vm) -> ThrowCompletionOr<Value> {
    let function = function_argument(vm)?;
    if let Some(executable) = function.bytecode_executable()
        && executable.jit_compile_state() == CompileState::Installed
    {
        executable.discard_jit_code(vm);
    }
    Ok(Value::UNDEFINED)
}

fn never_compile(vm: &Vm) -> ThrowCompletionOr<Value> {
    let function = function_argument(vm)?;
    if !vm.jit.options.collects_feedback() {
        return Ok(Value::UNDEFINED);
    }
    let executable = function.compiled_executable(vm)?;
    tier_up::wait_for_compile_job(vm, &executable);
    if executable.jit_compile_state() == CompileState::Installed {
        executable.discard_jit_code(vm);
    }
    // NB: Discarded code stays attached until no frame runs it, and is only detached (and counted) while the
    //     executable is discarding it.
    if executable.jit_compile_state() == CompileState::Discarding && !executable.detach_discarded_jit_code_if_unused(vm)
    {
        executable.refuse_jit_compile_once_detached();
        return Ok(Value::UNDEFINED);
    }
    tier_up::refuse_jit_compile(vm, &executable, RefusalReason::Requested);
    Ok(Value::UNDEFINED)
}

fn exit_count(vm: &Vm) -> ThrowCompletionOr<Value> {
    let function = function_argument(vm)?;
    let count = function
        .bytecode_executable()
        .and_then(|executable| executable.jit_code(vm).map(super::code::JitCode::exit_count))
        .unwrap_or(0);
    Ok(Value::from_i32(i32::try_from(count).unwrap_or(i32::MAX)))
}

fn exit_sites(vm: &Vm) -> ThrowCompletionOr<Value> {
    let function = function_argument(vm)?;
    let realm = vm.current_realm().expect("jit.exitSites runs in a realm");
    let sites = MarkedVec::new(vm);
    for (pc, kind) in function
        .bytecode_executable()
        .map(|executable| executable.jit_exit_sites())
        .unwrap_or_default()
    {
        sites.push(Value::from_utf8(vm, &format!("{kind:?}@{pc}")));
    }
    Ok(Value::from_object(Array::create_from_list(vm, realm, &sites)))
}

fn discard_count(vm: &Vm) -> ThrowCompletionOr<Value> {
    let function = function_argument(vm)?;
    let count = function
        .bytecode_executable()
        .map_or(0, |executable| executable.jit_discard_count());
    Ok(Value::from_i32(i32::try_from(count).unwrap_or(i32::MAX)))
}

#[allow(clippy::unnecessary_wraps, reason = "native functions return a completion")]
fn in_compiled_code(vm: &Vm) -> ThrowCompletionOr<Value> {
    // NB: The nearest frame that runs bytecode is the caller's; frames of native functions run none.
    let mut in_compiled_code = false;
    vm.for_each_live_execution_context(|frame| {
        if frame.executable.get().is_none() {
            return core::ops::ControlFlow::Continue(());
        }
        in_compiled_code = frame.runs_jit_code.get();
        core::ops::ControlFlow::Break(())
    });
    Ok(Value::from_bool(in_compiled_code))
}

#[allow(clippy::unnecessary_wraps, reason = "native functions return a completion")]
fn helper_decline_count(vm: &Vm) -> ThrowCompletionOr<Value> {
    Ok(Value::from_f64(vm.jit.helper_decline_count() as f64))
}

#[allow(clippy::unnecessary_wraps, reason = "native functions return a completion")]
fn attach_debugger(vm: &Vm) -> ThrowCompletionOr<Value> {
    let on_pause = vm.argument(0);
    let on_pause = on_pause.is_function().then(|| CellRoot::new(on_pause.as_object()));
    vm.enable_debugging();
    let debugger = vm.debugger().expect("debugging was just enabled");
    debugger.set_pause_callback(move |vm, pause| {
        if let Some(on_pause) = &on_pause {
            let frames = describe_paused_frames(vm, pause);
            // NB: Nothing can catch what this throws.
            let _ = call(vm, Value::from_object(on_pause.cell()), Value::UNDEFINED, &[frames])
                .and_then(|evaluations| evaluate_in_paused_frames(vm, pause, evaluations));
        }
        vm.debugger()
            .expect("execution is paused in the debugger")
            .continue_execution(ResumeMode::Continue);
    });
    Ok(Value::UNDEFINED)
}

/// The indices in the stack trace of the frames that run JavaScript.
fn described_frames<'a>(pause: &'a PauseInfo<'_>) -> impl Iterator<Item = usize> + 'a {
    (0..pause.stack_trace.len()).filter(|index| pause.stack_trace[*index].executable.is_some())
}

/// Evaluates source text in paused frames, for an array of pairs of the index of a frame among the described ones and
/// source text.
fn evaluate_in_paused_frames(vm: &Vm, pause: &PauseInfo<'_>, evaluations: Value) -> ThrowCompletionOr<()> {
    if !evaluations.is_object() {
        return Ok(());
    }
    let debugger = vm.debugger().expect("execution is paused in the debugger");
    let evaluations = evaluations.as_object();
    for index in 0..length_of_array_like(vm, &evaluations)? {
        let evaluation = evaluations.get(vm, &PropertyKey::from_number(index))?.to_object(vm)?;
        let frame = evaluation.get(vm, &PropertyKey::from_number(0u64))?.to_length(vm)? as usize;
        let source_text = evaluation
            .get(vm, &PropertyKey::from_number(1u64))?
            .to_utf16_string(vm)?;
        let frame = described_frames(pause).nth(frame).expect("the pause has the frame");
        debugger.evaluate_in_frame(
            vm,
            pause.execution_context(frame),
            Utf16View::of_string(&source_text),
            UpdateOriginalBindings::Yes,
        )?;
    }
    Ok(())
}

fn describe_paused_frames(vm: &Vm, pause: &PauseInfo<'_>) -> Value {
    let realm = vm.current_realm().expect("the paused code runs in a realm");
    let debugger = vm.debugger().expect("execution is paused in the debugger");
    let object_prototype = realm.intrinsics().object_prototype(vm);
    let frames = MarkedVec::new(vm);
    for index in described_frames(pause) {
        let context = pause.execution_context(index);
        let variables = Object::create(vm, realm, Some(object_prototype));
        for binding in debugger.bindings_for_frame(vm, context).values().iter() {
            if !binding.value.is_empty() {
                let name = PropertyKey::from(binding.name.clone());
                variables.define_direct_property(vm, &name, binding.value, DEFAULT_ATTRIBUTES);
            }
        }
        let frame = Object::create(vm, realm, Some(object_prototype));
        frames.push(Value::from_object(frame));
        let function = Value::from_utf16_string(vm, context.function_name().into());
        frame.define_direct_property(vm, &key("function"), function, DEFAULT_ATTRIBUTES);
        let variables = Value::from_object(variables);
        frame.define_direct_property(vm, &key("variables"), variables, DEFAULT_ATTRIBUTES);
    }
    Value::from_object(Array::create_from_list(vm, realm, &frames))
}

fn detach_debugger(vm: &Vm) -> ThrowCompletionOr<Value> {
    if vm.debugger().is_some_and(|debugger| debugger.is_paused()) {
        return vm.throw_completion_with_message(ErrorKind::TypeError, "The debugger is paused".into());
    }
    vm.disable_debugging();
    Ok(Value::UNDEFINED)
}
