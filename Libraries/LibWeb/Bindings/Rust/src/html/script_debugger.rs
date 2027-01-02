/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The debugger of the scripts of the window agent, which DevTools drives through HTML/Scripting/ScriptDebugger.h: it
//! attaches the debugger of the VM, hands its pauses to C++, and serves the frames of the paused stack while C++ waits
//! for DevTools to resume.

use core::cell::Cell;
use core::ffi::c_void;

use ak::{Utf16String, Utf16StringBuilder};
use libjs_rust::api::{
    DebuggerPauseInfo, Environment, ExecutionContext, GlobalEnvironment, MarkedVec, ObjectEnvironment,
    PauseOnExceptions, PauseReason, PropertyKey, ResumeMode, Root, UpdateOriginalBindings, Utf16View, Value, Vm,
    length_of_array_like,
};

use crate::bindings::global_object::window_from_global_object;
use crate::html::devtools_console::serialize_console_value;
use crate::html::devtools_object_table::{DebuggerObjectProperties, DebuggerValue, OwnedObjectTable, PropertiesError};
use crate::html::exception_reporting::extract_error_information;
use crate::html::script_registry::ScriptSources;
use crate::webdriver::json::{Json, JsonBuilder};

/// A frame of a pause, a ScriptDebuggerFrameABI of C++.
#[repr(C)]
struct FrameAbi {
    function_name: usize,
    line: u32,
    column: u32,
    has_position: bool,
    has_source_code: bool,
}

/// A pause, a ScriptDebuggerPauseABI of C++.
#[repr(C)]
struct PauseAbi {
    reason: u8,
    breakpoint_ids: *const u32,
    breakpoint_id_count: usize,
    has_exception: bool,
    exception_will_be_caught: bool,
    window: *mut c_void,
    frames: *const FrameAbi,
    frame_count: usize,
}

/// A WebView::DebuggerEnvironment of C++, which C++ lends for the call.
#[repr(C)]
struct DebuggerEnvironment {
    _opaque: [u8; 0],
}

// NB: The values of WebView::DebuggerEnvironmentType.
const ENVIRONMENT_TYPE_BLOCK: u8 = 0;
const ENVIRONMENT_TYPE_FUNCTION: u8 = 1;
const ENVIRONMENT_TYPE_OBJECT: u8 = 2;

unsafe extern "C" {
    fn web_html_script_debugger_did_pause(pause: &PauseAbi);
    fn web_html_script_debugger_append_environment(
        environments: *mut c_void,
        id: u64,
        environment_type: u8,
        has_function_name: bool,
        function_name: usize,
    ) -> *mut DebuggerEnvironment;
    fn web_html_script_debugger_append_binding(
        environment: *mut DebuggerEnvironment,
        name: usize,
        writable: bool,
    ) -> *const DebuggerValue;
    fn web_html_script_debugger_set_environment_object(environment: *mut DebuggerEnvironment) -> *const DebuggerValue;
    fn web_html_script_debugger_append_value(values: *mut c_void) -> *const DebuggerValue;
}

/// What the debugger knows while it is paused: the pause, and the objects that DevTools may expand, which live until it
/// resumes.
struct Paused<'a> {
    pause: &'a DebuggerPauseInfo<'a>,
    objects: Root<'static, OwnedObjectTable>,
}

thread_local! {
    // NB: Points to the Paused on the stack of did_pause() while the debugger is paused.
    static PAUSED: Cell<*const Paused<'static>> = const { Cell::new(core::ptr::null()) };
}

/// Runs the steps with what the debugger knows while it is paused, which it must be.
fn with_paused<R>(steps: impl FnOnce(&Vm, &Paused<'_>) -> R) -> R {
    let paused = PAUSED.with(Cell::get);
    // SAFETY: did_pause() points the slot to its Paused for as long as that lives, and clears it after.
    let paused = unsafe { paused.as_ref() }.expect("the debugger is paused");
    steps(Vm::of_this_thread(), paused)
}

impl Paused<'_> {
    fn frame(&self, frame: usize) -> &ExecutionContext {
        self.pause.execution_context(frame)
    }

    fn serialize_into(&self, vm: &Vm, value: Value, result: *const DebuggerValue) {
        // SAFETY: C++ lends the value for the call.
        let result = unsafe { result.as_ref() }.expect("a value is not null");
        self.objects.get().serialize_value_into(vm, value, result);
    }
}

fn pause_reason_into_abi(reason: PauseReason) -> u8 {
    match reason {
        PauseReason::Entry => 0,
        PauseReason::Breakpoint => 1,
        PauseReason::DebuggerStatement => 2,
        PauseReason::Exception => 3,
        PauseReason::Step => 4,
    }
}

fn did_pause(vm: &Vm, pause: &DebuggerPauseInfo<'_>) {
    // NB: C++ may ignore the pause, so this looks into no frame: the debugger copies the frames that compiled code runs
    //     for that, and may have their code continue in the interpreter.
    let function_names: Vec<Utf16String> = pause
        .stack_trace
        .iter()
        .map(|frame| frame.function_name().into())
        .collect();
    let frames: Vec<FrameAbi> = pause
        .stack_trace
        .iter()
        .zip(&function_names)
        .map(|(frame, function_name)| {
            let position = frame.source_range.as_ref().map(|source_range| source_range.start);
            FrameAbi {
                function_name: function_name.raw_identity(),
                line: position.map_or(0, |position| position.line),
                column: position.map_or(0, |position| position.column),
                has_position: position.is_some(),
                has_source_code: frame.source_code().is_some(),
            }
        })
        .collect();
    // NB: Finding the Window of the realm, which may be that of another world, only tells C++ the page that paused.
    let window = vm
        .current_realm()
        .and_then(|realm| window_from_global_object(realm.global_object()))
        .map_or(core::ptr::null_mut(), |window| window.as_ptr());
    let pause_abi = PauseAbi {
        reason: pause_reason_into_abi(pause.reason),
        breakpoint_ids: pause.breakpoint_ids.as_ptr(),
        breakpoint_id_count: pause.breakpoint_ids.len(),
        has_exception: pause.exception.is_some(),
        exception_will_be_caught: pause.exception_will_be_caught,
        window,
        frames: frames.as_ptr(),
        frame_count: frames.len(),
    };

    let paused = Paused {
        pause,
        objects: Root::new(Vm::of_this_thread(), OwnedObjectTable::default()),
    };
    let previous = PAUSED.with(|slot| slot.replace((&raw const paused).cast()));
    // SAFETY: The pause outlives the call, and the strings of its frames are kept alive above.
    unsafe { web_html_script_debugger_did_pause(&pause_abi) };
    PAUSED.with(|slot| slot.set(previous));
}

/// The source code that the frame of the paused stack runs, if the debugger is paused and the frame runs some.
pub(crate) fn paused_frame_source_code(frame: usize) -> Option<std::rc::Rc<libjs_rust::api::SourceCode>> {
    if PAUSED.with(Cell::get).is_null() {
        return None;
    }
    with_paused(|_, paused| {
        paused
            .pause
            .stack_trace
            .get(frame)
            .and_then(|frame| frame.source_code())
    })
}

/// The debugger of the VM, which must be attached.
fn debugger(vm: &Vm) -> core::cell::Ref<'_, libjs_rust::api::Debugger> {
    vm.debugger().expect("debugging is enabled")
}

/// Attaches the debugger of the VM, if it is not attached, which then hands each pause to C++.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_script_debugger_enable() {
    let vm = Vm::of_this_thread();
    if vm.debugging_enabled() {
        return;
    }
    vm.enable_debugging();
    debugger(vm).set_pause_callback(did_pause);
}

/// Detaches the debugger of the VM, which must not be paused.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_script_debugger_disable() {
    Vm::of_this_thread().disable_debugging();
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_script_debugger_is_enabled() -> bool {
    Vm::of_this_thread().debugging_enabled()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_script_debugger_is_paused() -> bool {
    Vm::of_this_thread()
        .debugger()
        .is_some_and(|debugger| debugger.is_paused())
}

/// Pauses at the next instruction that any script runs, if the debugger is attached.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_script_debugger_request_pause() {
    if let Some(debugger) = Vm::of_this_thread().debugger() {
        debugger.request_pause_on_next_bytecode_execution();
    }
}

/// Sets when the debugger pauses on exceptions, with a ScriptDebuggerPauseOnExceptions, if it is attached.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_script_debugger_set_pause_on_exceptions(mode: u8) {
    let mode = match mode {
        0 => PauseOnExceptions::None,
        1 => PauseOnExceptions::All,
        2 => PauseOnExceptions::Uncaught,
        _ => unreachable!("{mode} is not a mode of pausing on exceptions"),
    };
    if let Some(debugger) = Vm::of_this_thread().debugger() {
        debugger.set_pause_on_exceptions(mode);
    }
}

/// Writes the ID of a breakpoint, or the message of the error that adding it gave.
///
/// # Safety
///
/// The pointers must be writable.
unsafe fn write_breakpoint_result(
    result: Result<u32, &'static str>,
    breakpoint_id: *mut u32,
    error: *mut *const u8,
    error_length: *mut usize,
) -> bool {
    // SAFETY: The caller passes writable pointers.
    unsafe {
        match result {
            Ok(id) => {
                breakpoint_id.write(id);
                true
            }
            Err(message) => {
                error.write(message.as_ptr());
                error_length.write(message.len());
                false
            }
        }
    }
}

/// Adds a breakpoint in every script with the filename, at the first position at or after the line, and the column if
/// there is one. The debugger must be attached.
///
/// # Safety
///
/// `filename` must be a live Utf16String that C++ keeps for the call, and the other pointers must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_script_debugger_add_breakpoint(
    filename: usize,
    line: u32,
    has_column: bool,
    column: u32,
    breakpoint_id: *mut u32,
    error: *mut *const u8,
    error_length: *mut usize,
) -> bool {
    // SAFETY: The caller lends a live string.
    let filename = unsafe { Utf16String::from_raw_borrowed(filename) };
    let result = debugger(Vm::of_this_thread()).add_breakpoint(
        Utf16View::of_string(&filename),
        line,
        has_column.then_some(column),
    );
    // SAFETY: The caller passes writable pointers.
    unsafe { write_breakpoint_result(result, breakpoint_id, error, error_length) }
}

/// Like web_html_script_debugger_add_breakpoint(), but only in the source code of a script of a script registry.
///
/// # Safety
///
/// `sources` must be the live sources of a script registry, or null, and the other pointers must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_script_debugger_add_breakpoint_in_script(
    sources: *const ScriptSources,
    script_id: u64,
    line: u32,
    has_column: bool,
    column: u32,
    breakpoint_id: *mut u32,
    error: *mut *const u8,
    error_length: *mut usize,
) -> bool {
    // SAFETY: The caller passes live sources, or null.
    let source_code = unsafe { sources.as_ref() }.and_then(|sources| sources.source_code(script_id));
    let result = match source_code {
        Some(source_code) => debugger(Vm::of_this_thread()).add_breakpoint_for_source_code(
            source_code,
            line,
            has_column.then_some(column),
        ),
        None => Err("Unable to locate debugger source"),
    };
    // SAFETY: The caller passes writable pointers.
    unsafe { write_breakpoint_result(result, breakpoint_id, error, error_length) }
}

/// Removes the breakpoint of the ID, if the debugger is attached.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_script_debugger_remove_breakpoint(breakpoint_id: u32) {
    if let Some(debugger) = Vm::of_this_thread().debugger() {
        debugger.remove_breakpoint(breakpoint_id);
    }
}

/// Resumes the paused debugger, stepping as the WebView::DebuggerResumeMode says.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_script_debugger_continue(mode: u8) {
    let mode = match mode {
        0 => ResumeMode::Continue,
        1 => ResumeMode::StepInto,
        2 => ResumeMode::StepOut,
        3 => ResumeMode::StepOver,
        _ => unreachable!("{mode} is not a resume mode"),
    };
    debugger(Vm::of_this_thread()).continue_execution(mode);
}

/// Resumes after a pause that C++ filters out, without cancelling a step in progress.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_script_debugger_continue_preserving_step_state() {
    debugger(Vm::of_this_thread()).continue_execution_preserving_step_state();
}

/// Evaluates the source text in the frame of the paused stack, as a direct eval.
fn evaluate_in_frame(vm: &Vm, paused: &Paused<'_>, frame: usize, source_text: Utf16View<'_>) -> Result<Value, Value> {
    let execution_context = paused.frame(frame);
    // NB: A frame of a native function runs no executable, so there is nothing to evaluate in. This reads as throwing
    //     undefined.
    if execution_context.source_code().is_none() {
        return Err(Value::UNDEFINED);
    }
    debugger(vm)
        .evaluate_in_frame(vm, execution_context, source_text, UpdateOriginalBindings::Yes)
        .map_err(|throw| throw.value())
}

/// Evaluates the condition of a breakpoint in the frame: 0 if it is false, 1 if it is true, and 2 if it threw, with the
/// text of what it threw in `error`.
///
/// # Safety
///
/// `condition` must be a live Utf16String that C++ keeps for the call, and `error` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_script_debugger_evaluate_condition(
    frame: usize,
    condition: usize,
    error: *mut usize,
) -> u8 {
    // SAFETY: The caller lends a live string.
    let condition = unsafe { Utf16String::from_raw_borrowed(condition) };
    with_paused(
        |vm, paused| match evaluate_in_frame(vm, paused, frame, Utf16View::of_string(&condition)) {
            Ok(value) => u8::from(value.to_boolean()),
            Err(exception) => {
                // SAFETY: The caller passes a writable pointer, and adopts the string.
                unsafe { error.write(exception.to_utf16_string_without_side_effects().into_raw()) };
                2
            }
        },
    )
}

/// The most arguments that a logpoint logs.
const MAXIMUM_LOGPOINT_ARGUMENT_COUNT: u64 = 1000;

/// The arguments of the message of a logpoint, whose log value is a list of expressions in the frame.
fn logpoint_arguments(
    vm: &Vm,
    paused: &Paused<'_>,
    frame: usize,
    log_value: &Utf16String,
) -> Result<Vec<Json>, String> {
    let error_text =
        |exception: Value| Utf16View::of_string(&exception.to_utf16_string_without_side_effects()).to_utf8();

    let mut expression = Utf16StringBuilder::new();
    expression.append_ascii("[");
    expression.append(Utf16View::of_string(log_value));
    expression.append_ascii("]");
    let expression = expression.into_utf16_string();
    let value = evaluate_in_frame(vm, paused, frame, Utf16View::of_string(&expression)).map_err(error_text)?;
    if !value.is_object() {
        return Err("Logpoint expression did not produce an argument list".to_string());
    }
    let array = value.as_object();
    let length = length_of_array_like(vm, &array).map_err(|throw| error_text(throw.value()))?;
    let arguments = MarkedVec::new(vm);
    for index in 0..length.min(MAXIMUM_LOGPOINT_ARGUMENT_COUNT) {
        let argument = array
            .get(vm, &PropertyKey::from_number(index))
            .map_err(|throw| error_text(throw.value()))?;
        arguments.push(argument);
    }
    Ok(arguments
        .values()
        .iter()
        .map(|argument| serialize_console_value(vm, *argument))
        .collect())
}

/// Appends to the builder the arguments of the message of a logpoint as an array, and returns true, or the text of the
/// error that evaluating them gave, and returns false.
///
/// # Safety
///
/// `log_value` must be a live Utf16String that C++ keeps for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_script_debugger_evaluate_logpoint(
    frame: usize,
    log_value: usize,
    builder: &JsonBuilder,
) -> bool {
    // SAFETY: The caller lends a live string.
    let log_value = unsafe { Utf16String::from_raw_borrowed(log_value) };
    with_paused(|vm, paused| match logpoint_arguments(vm, paused, frame, &log_value) {
        Ok(arguments) => {
            Json::Array(arguments).append_to(builder);
            true
        }
        Err(message) => {
            Json::String(message.into_bytes()).append_to(builder);
            false
        }
    })
}

/// Serializes the this value of the frame into the result.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_script_debugger_frame_this_value(frame: usize, result: *const DebuggerValue) {
    with_paused(|vm, paused| {
        let this_value = paused.frame(frame).this_value.get();
        let this_value = if this_value.is_empty() {
            Value::UNDEFINED
        } else {
            this_value
        };
        paused.serialize_into(vm, this_value, result);
    });
}

/// Appends the arguments that the call of the frame passed to the vector of WebView::DebuggerValue.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_script_debugger_frame_arguments(frame: usize, values: *mut c_void) {
    with_paused(|vm, paused| {
        let context = paused.frame(frame);
        let arguments = context.arguments();
        let passed = (context.passed_argument_count.get() as usize).min(arguments.len());
        let passed_arguments = MarkedVec::new(vm);
        for argument in &arguments[..passed] {
            passed_arguments.push(argument.get());
        }
        for argument in passed_arguments.values().iter() {
            // SAFETY: C++ lends the vector for the call, and returns the value it appended.
            let result = unsafe { web_html_script_debugger_append_value(values) };
            paused.serialize_into(vm, *argument, result);
        }
    });
}

/// Serializes the exception that the debugger paused on, or undefined, into the result.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_script_debugger_exception(result: *const DebuggerValue) {
    with_paused(|vm, paused| {
        paused.serialize_into(vm, paused.pause.exception.unwrap_or(Value::UNDEFINED), result);
    });
}

/// Appends the environments of the frame, from its own scope out to the global object, to the vector of
/// WebView::DebuggerEnvironment, taking their IDs from the count.
///
/// # Safety
///
/// `next_environment_id` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_script_debugger_frame_environments(
    frame: usize,
    environments: *mut c_void,
    next_environment_id: *mut u64,
) {
    with_paused(|vm, paused| {
        let take_id = || {
            // SAFETY: The caller passes a writable count.
            unsafe {
                let id = *next_environment_id;
                *next_environment_id = id + 1;
                id
            }
        };
        let append_environment = |id: u64, environment_type: u8, function_name: Option<Utf16String>| {
            let raw_name = function_name.as_ref().map_or(0, Utf16String::raw_identity);
            // SAFETY: C++ lends the vector for the call, and copies the name.
            unsafe {
                web_html_script_debugger_append_environment(
                    environments,
                    id,
                    environment_type,
                    function_name.is_some(),
                    raw_name,
                )
            }
        };
        let append_binding =
            |environment: *mut DebuggerEnvironment, name: &Utf16String, writable: bool, value: Value| {
                // SAFETY: C++ lends the environment for the call, copies the name, and returns the value it appended.
                let result =
                    unsafe { web_html_script_debugger_append_binding(environment, name.raw_identity(), writable) };
                paused.serialize_into(vm, value, result);
            };
        let append_object_environment = |object: Value| {
            let environment = append_environment(take_id(), ENVIRONMENT_TYPE_OBJECT, None);
            // SAFETY: C++ lends the environment for the call, and returns its object.
            let result = unsafe { web_html_script_debugger_set_environment_object(environment) };
            paused.serialize_into(vm, object, result);
        };
        let append_declarative_environment =
            |environment: &libjs_rust::api::DeclarativeEnvironment, environment_type: u8, function_name| {
                let debugger_environment = append_environment(take_id(), environment_type, function_name);
                for name in environment.bindings() {
                    // NB: A module environment asserts that only strict code reads its bindings, and how a declarative
                    //     environment reads a binding doesn't otherwise depend on strictness.
                    let value = environment.get_binding_value(vm, &name, true).unwrap_or(Value::EMPTY);
                    let writable = environment.binding_is_mutable_by_name(&name);
                    append_binding(debugger_environment, &name.into(), writable, value);
                }
            };

        let context = paused.frame(frame);
        if context.source_code().is_some() {
            let id = take_id();
            let bindings = debugger(vm).bindings_for_frame(vm, context);
            if !bindings.values().is_empty() {
                let environment =
                    append_environment(id, ENVIRONMENT_TYPE_FUNCTION, Some(context.function_name().into()));
                for binding in bindings.values().iter() {
                    append_binding(environment, &(&binding.name).into(), binding.is_mutable, binding.value);
                }
            }
        }

        let mut environment = debugger(vm).lexical_environment_for_frame(context);
        while let Some(current) = environment {
            if let Some(global_environment) = current.downcast_ref::<GlobalEnvironment>() {
                append_declarative_environment(&global_environment.declarative_record(), ENVIRONMENT_TYPE_BLOCK, None);
                append_object_environment(Value::from_object(global_environment.global_this_value()));
            } else if let Some(declarative_environment) = current.as_declarative_environment() {
                let function_name = current
                    .downcast_ref::<libjs_rust::api::FunctionEnvironment>()
                    .map(|function_environment| function_environment.function_object().name_for_call_stack());
                let environment_type = if function_name.is_some() {
                    ENVIRONMENT_TYPE_FUNCTION
                } else {
                    ENVIRONMENT_TYPE_BLOCK
                };
                append_declarative_environment(declarative_environment, environment_type, function_name);
            } else if let Some(object_environment) = current.downcast_ref::<ObjectEnvironment>() {
                append_object_environment(Value::from_object(object_environment.binding_object()));
            }
            environment = Environment::outer_environment(&current);
        }
    });
}

/// Evaluates the source text in the frame, and serializes its completion value into the result. Returns whether it
/// completed normally, and otherwise writes the text of what it threw, which the caller adopts.
///
/// # Safety
///
/// `source_text` must be a live Utf16String that C++ keeps for the call, and `exception_message` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_script_debugger_evaluate_in_frame(
    frame: usize,
    source_text: usize,
    result: *const DebuggerValue,
    exception_message: *mut usize,
) -> bool {
    // SAFETY: The caller lends a live string.
    let source_text = unsafe { Utf16String::from_raw_borrowed(source_text) };
    with_paused(
        |vm, paused| match evaluate_in_frame(vm, paused, frame, Utf16View::of_string(&source_text)) {
            Ok(value) => {
                paused.serialize_into(vm, value, result);
                true
            }
            Err(exception) => {
                paused.serialize_into(vm, exception, result);
                let information = extract_error_information(vm, exception);
                // SAFETY: Guaranteed by the caller.
                unsafe { exception_message.write(information.message.into_raw()) };
                false
            }
        },
    )
}

/// Runs the steps with the objects of the pause, if the debugger is paused.
pub(crate) fn with_objects_of_pause<R>(steps: impl FnOnce(&Vm, &OwnedObjectTable) -> R) -> Option<R> {
    (!PAUSED.with(Cell::get).is_null()).then(|| with_paused(|vm, paused| steps(vm, paused.objects.get())))
}

/// Lists the prototype and the own properties of the object of the ID, of the pause, into the result.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_script_debugger_object_properties(
    object_id: u64,
    result: &DebuggerObjectProperties,
) -> PropertiesError {
    if PAUSED.with(Cell::get).is_null() {
        return PropertiesError::UnknownObject;
    }
    with_paused(|vm, paused| {
        paused
            .objects
            .get()
            .properties_for_object(vm, object_id, result)
            .unwrap_or(PropertiesError::UnknownObject)
    })
}
