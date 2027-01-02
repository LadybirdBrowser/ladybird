/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The slow paths for calls, function and class creation, and their helpers.

use ak::ScopeGuard;
use core::cell::Cell;
use libjs_abi::ArgumentsKind;

use super::property_access::running_class_constructor;
use super::{ValueSlice, strict_at, throw_error};
use crate::bytecode::executable::Executable;
use crate::bytecode::feedback::call_feedback_flags;
use crate::bytecode::op;
use crate::bytecode::property_access::Strict;
use crate::gc::root::MarkedVec;
use crate::interpreter::runtime_functions::{
    SlowPathControl, asm_try, handle_asm_exception, unimplemented_runtime_function,
};
use crate::interpreter::slow_paths::feedback;
use crate::interpreter::vm::{EvalMode, Vm};
use crate::jit::code::EntryStatus;
use crate::jit::entry_exit::{can_enter_jit_code, enter_jit_code};
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::execution_context::ExecutionContext;
use crate::layout::feedback::CallFeedbackForwarding;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::{
    self, CallerMode, create_mapped_arguments_object, create_unmapped_arguments_object, function_object_as_object,
    function_with_frame_as_this_environment, get_this_environment, perform_eval,
};
use crate::runtime::array::Array;
use crate::runtime::bound_function::BoundFunction;
use crate::runtime::class_construction::ClassHeritage;
use crate::runtime::class_construction::class_proto_parent;
use crate::runtime::class_construction::construct_class;
use crate::runtime::class_field_definition::{ClassElementName, ClassFieldInitializer};
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::ecmascript_function_object::{
    EcmascriptFunctionObject, as_ecmascript_function_object, value_as_ecmascript_function_object,
};
use crate::runtime::environment::InitializeBindingHint;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_environment::FunctionEnvironment;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::iterator::get_iterator_values;
use crate::runtime::native_javascript_backed_function::NativeJavaScriptBackedFunction;
use crate::runtime::object::{IndexedStorageKind, NewElements, Object, StackFrameInfo};
use crate::runtime::property_attributes::{Attribute, PropertyAttributes};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::realm_watchpoints;
use crate::runtime::shared_function_instance_data::{ClassFieldInitializerName, ConstructorKind, FunctionKind};

/// How a call instruction calls its callee.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CallType {
    Call,
    Construct,
    DirectEval(CallerMode),
}

fn caller_mode_at(vm: &Vm, pc: u32) -> CallerMode {
    if strict_at(vm, pc) == Strict::Yes {
        CallerMode::Strict
    } else {
        CallerMode::NonStrict
    }
}

/// The Array the bytecode collected the arguments of a call into.
fn as_array_exotic_object(value: Value) -> Gc<Array> {
    value
        .as_object()
        .downcast::<Array>()
        .expect("the arguments of the call are an Array")
}

fn internal_call(
    vm: &Vm,
    function: Gc<FunctionObject>,
    callee_context: &ExecutionContext,
    this_value: Value,
) -> ThrowCompletionOr<Value> {
    let function = function_object_as_object(function);
    let Some(internal_call) = function.internal_call_method() else {
        unimplemented_runtime_function(&format!("[[Call]] of a {}", function.class().name), 0);
    };
    internal_call(&function, vm, callee_context, this_value)
}

fn internal_construct(
    vm: &Vm,
    function: Gc<FunctionObject>,
    callee_context: &ExecutionContext,
    new_target: Gc<FunctionObject>,
) -> ThrowCompletionOr<Gc<Object>> {
    let function = function_object_as_object(function);
    let Some(internal_construct) = function.internal_construct_method() else {
        unimplemented_runtime_function(&format!("[[Construct]] of a {}", function.class().name), 0);
    };
    internal_construct(&function, vm, callee_context, new_target)
}

fn stack_frame_info_for_call(
    vm: &Vm,
    function: Gc<FunctionObject>,
    argument_count: u32,
) -> ThrowCompletionOr<StackFrameInfo> {
    let mut stack_frame_info = StackFrameInfo {
        argument_count,
        ..Default::default()
    };
    function.get_stack_frame_info(vm, &mut stack_frame_info)?;
    Ok(stack_frame_info)
}

fn argument_count_of(count: usize) -> u32 {
    u32::try_from(count).expect("the argument count fits in u32")
}

pub fn stack_overflow(vm: &Vm, pc: u32) -> SlowPathControl {
    throw_error(vm, pc, ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[])
}

pub fn get_super_constructor(vm: &Vm, pc: u32, values: &mut op::GetSuperConstructorValues) -> SlowPathControl {
    let super_constructor = abstract_operations::get_super_constructor(vm);
    values.dst = super_constructor.map_or(Value::NULL, Value::from_object);
    SlowPathControl::continue_at(pc + op::GetSuperConstructor::LENGTH)
}

/// The [[ClassFieldInitializerName]] of the running field initializer, whose field has a computed key.
pub fn get_class_field_initializer_name(
    vm: &Vm,
    pc: u32,
    values: &mut op::GetClassFieldInitializerNameValues,
) -> SlowPathControl {
    let function = vm
        .running_execution_context_ref()
        .function
        .get()
        .and_then(as_ecmascript_function_object)
        .expect("a field initializer is an ECMAScript function");
    let ClassFieldInitializerName::PropertyKey(name) = function.class_field_initializer_name() else {
        unreachable!("a field with a computed key is named by a property key");
    };
    values.dst = name.to_value(vm);
    SlowPathControl::continue_at(pc + op::GetClassFieldInitializerName::LENGTH)
}

pub fn get_class_proto_parent(vm: &Vm, pc: u32, values: &mut op::GetClassProtoParentValues) -> SlowPathControl {
    values.dst = asm_try!(vm, pc, class_proto_parent(vm, values.super_class));
    SlowPathControl::continue_at(pc + op::GetClassProtoParent::LENGTH)
}

pub fn new_class(
    vm: &Vm,
    pc: u32,
    instruction: &op::NewClass,
    values: &mut op::NewClassValues,
    element_keys: &[Value],
) -> SlowPathControl {
    let mut heritage = None;
    if instruction.super_class.get().is_some() {
        assert!(instruction.proto_parent.get().is_some());
        heritage = Some(ClassHeritage {
            super_class: values.super_class,
            proto_parent: values.proto_parent,
        });
    }
    let element_keys = super::operand_list(vm, instruction.element_keys_are_in_array, element_keys);
    let element_keys = element_keys.values();
    let element_keys = &*element_keys;

    let class_environment = instruction.class_environment.get().map_or_else(
        || vm.lexical_environment(),
        |_| Some(values.class_environment.as_environment()),
    );
    let executable = vm.current_executable();
    let blueprint = executable.class_blueprint(instruction.class_blueprint_index);

    let mut binding_name = None;
    let class_name;
    if !blueprint.has_name
        && let Some(lhs_name) = instruction.lhs_name.index_in(executable.bytecode())
    {
        class_name = ClassElementName::PropertyKey(PropertyKey::from(executable.identifier(lhs_name).clone()));
    } else if !blueprint.has_name && instruction.computed_name.get().is_some() {
        class_name = ClassElementName::PropertyKey(asm_try!(vm, pc, values.computed_name.to_property_key(vm)));
    } else {
        class_name = ClassElementName::PropertyKey(PropertyKey::from(blueprint.name.clone()));
        if blueprint.has_name {
            binding_name = Some(blueprint.name.clone());
        }
    }

    let retval = asm_try!(
        vm,
        pc,
        construct_class(
            vm,
            blueprint,
            executable,
            class_environment,
            heritage,
            element_keys,
            binding_name.as_ref(),
            &class_name,
        )
    );
    values.dst = Value::from_object(retval);
    SlowPathControl::continue_at(pc + instruction.length())
}

#[cold]
fn throw_type_error_for_callee(vm: &Vm, callee: Value, callee_type: &str) -> ThrowCompletionOr<()> {
    let program_counter = vm.running_execution_context_ref().program_counter.get();
    if let Some(text) = vm.current_executable().callee_text_at(program_counter) {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::IsNotAEvaluatedFrom,
            &[&callee, &callee_type, &text],
        );
    }
    vm.throw_completion(ErrorKind::TypeError, ErrorType::IsNotA, &[&callee, &callee_type])
}

pub(crate) fn throw_if_needed_for_call(vm: &Vm, callee: Value, call_type: CallType) -> ThrowCompletionOr<()> {
    match call_type {
        CallType::Call | CallType::DirectEval(_) if !callee.is_function() => {
            throw_type_error_for_callee(vm, callee, "function")
        }
        CallType::Construct if !callee.is_constructor() => throw_type_error_for_callee(vm, callee, "constructor"),
        _ => Ok(()),
    }
}

/// Whether `callee` is the realm's %eval%, which makes a direct eval call evaluate its argument.
fn is_intrinsic_eval_function(vm: &Vm, callee: Value) -> bool {
    let realm = vm.current_realm().expect("a call runs in a realm");
    realm
        .intrinsics()
        .eval_function_if_made()
        .is_some_and(|eval| callee == Value::from_object(eval))
}

fn fill_from_values(slots: &[Cell<Value>], arguments: &[Value]) {
    for (slot, argument) in slots.iter().zip(arguments) {
        slot.set(*argument);
    }
}

fn fill_from_array(slots: &[Cell<Value>], array: Gc<Array>) {
    for (index, slot) in slots.iter().enumerate() {
        let index = u32::try_from(index).expect("the argument index fits in u32");
        slot.set(array.indexed_get(index).map_or(Value::UNDEFINED, |value| value.value));
    }
}

/// Calls `call` with a new frame for `function`, which is freed afterwards. The argument slots are not initialized, so
/// `fill_arguments` must set every one it gets.
fn with_callee_context<T>(
    vm: &Vm,
    function: Gc<FunctionObject>,
    argument_count: u32,
    fill_arguments: impl FnOnce(&[Cell<Value>]),
    call: impl FnOnce(&ExecutionContext) -> ThrowCompletionOr<T>,
) -> ThrowCompletionOr<T> {
    let stack_frame_info = stack_frame_info_for_call(vm, function, argument_count)?;

    let stack = vm.interpreter_stack();
    let stack_mark = stack.top.get();
    let Some(callee_context) = stack.allocate(
        stack_frame_info.registers_and_locals_count,
        stack_frame_info.constant_count,
        argument_count.max(stack_frame_info.argument_count),
    ) else {
        return vm.throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
    };
    let _deallocate_guard = ScopeGuard::new(|| {
        if stack.top.get() > stack_mark {
            stack.deallocate(stack_mark);
        }
    });
    // SAFETY: The frame was just allocated and stays allocated until the guard frees it.
    let callee_context = unsafe { callee_context.as_ref() };

    let (arguments, missing_arguments) = callee_context.arguments().split_at(argument_count as usize);
    fill_arguments(arguments);
    for slot in missing_arguments {
        slot.set(Value::UNDEFINED);
    }
    callee_context.passed_argument_count.set(argument_count);

    call(callee_context)
}

fn execute_call(
    call_type: CallType,
    vm: &Vm,
    callee: Value,
    this_value: Value,
    argument_count: u32,
    fill_arguments: impl FnOnce(&[Cell<Value>]),
) -> ThrowCompletionOr<Value> {
    throw_if_needed_for_call(vm, callee, call_type)?;

    let function = callee.as_function();
    with_callee_context(
        vm,
        function,
        argument_count,
        fill_arguments,
        |callee_context| match call_type {
            CallType::DirectEval(caller_mode) if is_intrinsic_eval_function(vm, callee) => {
                perform_eval(vm, callee_context.argument(0), caller_mode, EvalMode::Direct)
            }
            CallType::Call | CallType::DirectEval(_) => internal_call(vm, function, callee_context, this_value),
            CallType::Construct => internal_construct(vm, function, callee_context, function).map(Value::from_object),
        },
    )
}

#[inline(never)]
pub(crate) fn execute_call_with_arguments(
    call_type: CallType,
    vm: &Vm,
    callee: Value,
    this_value: Value,
    arguments: &[Value],
) -> ThrowCompletionOr<Value> {
    execute_call(
        call_type,
        vm,
        callee,
        this_value,
        argument_count_of(arguments.len()),
        |slots| fill_from_values(slots, arguments),
    )
}

/// A slow path can push a new frame or resume an existing one, even at offset zero.
/// JIT callers handle a new frame in finish_generic_call() instead.
fn finish_call(vm: &Vm, control: SlowPathControl) -> SlowPathControl {
    if control == SlowPathControl::ENTER_FRAME {
        return start_inline_frame(vm);
    }
    control
}

/// Run the new frame in its installed code if possible. A return resumes the caller and an
/// exit resumes the frame the JIT left running. The slow path has already bound the receiver.
pub(super) fn start_inline_frame(vm: &Vm) -> SlowPathControl {
    if !can_enter_jit_code(vm, &vm.current_executable()) {
        return SlowPathControl::dispatch_at(0);
    }
    let frame = vm.running_execution_context().expect("the callee is running");
    let result = enter_jit_code(vm, frame);
    match result.status {
        EntryStatus::Returned => vm.return_from_running_frame(Value::from_bits(result.value)),
        EntryStatus::Resume => {}
        EntryStatus::ExitInterpreter => return SlowPathControl::EXIT,
    }
    SlowPathControl::dispatch_at(vm.running_execution_context_ref().program_counter.get())
}

pub fn call(
    vm: &Vm,
    pc: u32,
    instruction: &op::Call,
    values: &mut op::CallValues,
    arguments: &[Value],
) -> SlowPathControl {
    let control = call_impl(vm, pc, instruction, values, arguments);
    finish_call(vm, control)
}

pub(crate) fn call_impl(
    vm: &Vm,
    pc: u32,
    instruction: &op::Call,
    values: &mut op::CallValues,
    arguments: &[Value],
) -> SlowPathControl {
    if values.callee.is_object()
        && let Some(bound) = values.callee.as_object().downcast::<BoundFunction>()
    {
        let target = Value::from_object(bound.bound_target_function()).as_cell();
        let argument_count = bound.bound_arguments_count() + arguments.len();
        feedback::record_forwarded_call(
            vm,
            vm.running_execution_context_ref(),
            pc,
            values.callee.as_cell(),
            target,
            CallFeedbackForwarding::Bound,
            argument_count,
        );
    }
    if let Some(builtin) = value_as_native_javascript_backed_function(values.callee)
        && vm.is_in_current_realm(builtin.as_function_object_gc())
        && let Some(executable) = builtin.inline_call_executable(vm)
    {
        record_callback(vm, vm.running_execution_context_ref(), pc, builtin, arguments);
        // NB: Stack traces show the caller at its program counter.
        vm.running_execution_context_ref().program_counter.set(pc);
        if vm
            .push_builtin_inline_frame(
                builtin,
                executable,
                arguments,
                argument_count_of(arguments.len()),
                pc + instruction.length(),
                instruction.dst.0.into(),
                values.this_value,
            )
            .is_some()
        {
            return SlowPathControl::ENTER_FRAME;
        }
    }
    values.dst = asm_try!(
        vm,
        pc,
        execute_call_with_arguments(CallType::Call, vm, values.callee, values.this_value, arguments)
    );
    feedback::record_call_value(vm, instruction.call_feedback, values.dst);
    SlowPathControl::continue_at(pc + instruction.length())
}

pub fn call_direct_eval(
    vm: &Vm,
    pc: u32,
    instruction: &op::CallDirectEval,
    values: &mut op::CallDirectEvalValues,
    arguments: &[Value],
) -> SlowPathControl {
    feedback::record_call(vm, instruction.call_feedback, values.callee, call_feedback_flags::NONE);
    values.dst = asm_try!(
        vm,
        pc,
        execute_call_with_arguments(
            CallType::DirectEval(caller_mode_at(vm, pc)),
            vm,
            values.callee,
            values.this_value,
            arguments,
        )
    );
    feedback::record_call_value(vm, instruction.call_feedback, values.dst);
    SlowPathControl::continue_at(pc + instruction.length())
}

fn call_with_argument_array_impl(
    call_type: CallType,
    vm: &Vm,
    callee: Value,
    this_value: Value,
    arguments: Value,
) -> ThrowCompletionOr<Value> {
    let arguments = as_array_exotic_object(arguments);
    execute_call(
        call_type,
        vm,
        callee,
        this_value,
        arguments.indexed_array_like_size(),
        |slots| fill_from_array(slots, arguments),
    )
}

pub fn call_with_argument_array(
    vm: &Vm,
    pc: u32,
    instruction: &op::CallWithArgumentArray,
    values: &mut op::CallWithArgumentArrayValues,
) -> SlowPathControl {
    feedback::record_call(vm, instruction.call_feedback, values.callee, call_feedback_flags::NONE);
    values.dst = asm_try!(
        vm,
        pc,
        call_with_argument_array_impl(CallType::Call, vm, values.callee, values.this_value, values.arguments)
    );
    feedback::record_call_value(vm, instruction.call_feedback, values.dst);
    SlowPathControl::continue_at(pc + op::CallWithArgumentArray::LENGTH)
}

/// The arguments a rest parameter collects, without the padding for missing parameters.
fn rest_parameter_values(frame: &ExecutionContext, rest_index: u32) -> impl ExactSizeIterator<Item = Value> + '_ {
    frame
        .arguments()
        .iter()
        .take(frame.passed_argument_count.get() as usize)
        .skip(rest_index as usize)
        .map(core::cell::Cell::get)
}

/// Calls `call` with `prefix` followed by the spread of the rest parameter of the running frame, for the
/// CallWithRestArguments instruction at `pc`: `rest` is the parameter at `rest_index`, unless the code made no array for
/// it (see `ExecutableData::rest_parameter_is_only_forwarded`).
pub(crate) fn call_with_spread_of_rest_parameter(
    vm: &Vm,
    pc: u32,
    rest_index: u32,
    mut rest: Value,
    prefix: impl ExactSizeIterator<Item = Value>,
    call: impl FnOnce(&[Value]) -> SlowPathControl,
) -> SlowPathControl {
    let frame = vm.running_execution_context_ref();
    if vm.current_executable().rest_parameter_is_only_forwarded() {
        let rest_arguments = rest_parameter_values(frame, rest_index);
        let realm = vm.current_realm().expect("there is a current realm");
        // OPTIMIZATION: Nothing can observe the iteration of a new array with the array iterators of the realm, which
        //               gives the arguments that the array would hold.
        if realm_watchpoints::arrays_have_builtin_iterator_method(vm, realm)
            && realm_watchpoints::array_iterators_have_builtin_next(vm, realm)
        {
            let mut arguments = ArgumentStorage::empty();
            arguments.fill(vm, prefix.len() + rest_arguments.len(), |slots| {
                for (slot, value) in slots.iter_mut().zip(prefix.chain(rest_arguments)) {
                    *slot = value;
                }
            });
            return call(&arguments.values());
        }
        // NB: The array that CreateRestParams did not make. This is the one instruction that reads it, and it runs
        //     once at most.
        let array = Array::create_with_elements(vm, realm, |defer_gc| {
            NewElements::from_values(vm, defer_gc, rest_arguments)
        });
        rest = Value::from_object(array);
    }
    let arguments = MarkedVec::with_capacity(vm, prefix.len());
    for value in prefix {
        arguments.push(value);
    }
    let completion = get_iterator_values(vm, rest, |value| {
        arguments.push(value);
        None
    });
    if completion.is_error() {
        return handle_asm_exception(vm, pc, completion.value());
    }
    call(&arguments.values())
}

/// `f(a, b, ...rest)`, where `rest` is the rest parameter of the function.
pub fn call_with_rest_arguments(
    vm: &Vm,
    pc: u32,
    instruction: &op::CallWithRestArguments,
    values: &mut op::CallWithRestArgumentsValues,
    prefix: &[Value],
) -> SlowPathControl {
    feedback::record_call(vm, instruction.call_feedback, values.callee, call_feedback_flags::NONE);
    let callee = values.callee;
    let this_value = values.this_value;
    let return_pc = pc + instruction.length();
    let dst = &mut values.dst;
    call_with_spread_of_rest_parameter(
        vm,
        pc,
        instruction.rest_index,
        values.rest,
        prefix.iter().copied(),
        |arguments| {
            *dst = asm_try!(
                vm,
                pc,
                execute_call_with_arguments(CallType::Call, vm, callee, this_value, arguments)
            );
            feedback::record_call_value(vm, instruction.call_feedback, *dst);
            SlowPathControl::continue_at(return_pc)
        },
    )
}

pub fn call_direct_eval_with_argument_array(
    vm: &Vm,
    pc: u32,
    instruction: &op::CallDirectEvalWithArgumentArray,
    values: &mut op::CallDirectEvalWithArgumentArrayValues,
) -> SlowPathControl {
    feedback::record_call(vm, instruction.call_feedback, values.callee, call_feedback_flags::NONE);
    values.dst = asm_try!(
        vm,
        pc,
        call_with_argument_array_impl(
            CallType::DirectEval(caller_mode_at(vm, pc)),
            vm,
            values.callee,
            values.this_value,
            values.arguments,
        )
    );
    feedback::record_call_value(vm, instruction.call_feedback, values.dst);
    SlowPathControl::continue_at(pc + op::CallDirectEvalWithArgumentArray::LENGTH)
}

pub fn call_construct(
    vm: &Vm,
    pc: u32,
    instruction: &op::CallConstruct,
    values: &mut op::CallConstructValues,
    arguments: &[Value],
) -> SlowPathControl {
    let control = call_construct_impl(vm, pc, instruction, values, arguments);
    finish_call(vm, control)
}

/// Base constructors receive a new object on entry. Derived constructors
/// bind their receiver in super() and use it when they return undefined.
#[allow(clippy::too_many_arguments)]
fn enter_inline_constructor(
    vm: &Vm,
    pc: u32,
    function: Gc<EcmascriptFunctionObject>,
    executable: Gc<Executable>,
    new_target: Gc<FunctionObject>,
    arguments: &[Value],
    return_pc: u32,
    dst_raw: u32,
) -> SlowPathControl {
    let mut this_object = None;
    if function.constructor_kind() == ConstructorKind::Base {
        // 10.2.2 [[Construct]], step 3.a: Let thisArgument be ? OrdinaryCreateFromConstructor(newTarget,
        // "%Object.prototype%").
        // NB: With room for the properties the constructor is known to add.
        this_object = Some(asm_try!(
            vm,
            pc,
            Object::create_from_constructor_for_construct(vm, new_target, function.shared_data())
        ));
    }
    let Some(context) = vm.push_inline_frame_without_this(
        function,
        executable,
        arguments,
        argument_count_of(arguments.len()),
        return_pc,
        dst_raw,
        Some(function_object_as_object(new_target)),
        true,
    ) else {
        return throw_error(vm, pc, ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
    };
    // SAFETY: This is the newly pushed frame, before the constructor starts running.
    let context = unsafe { context.as_ref() };
    if let Some(this_object) = this_object {
        vm.bind_this_in_inline_frame(function, context, Value::from_object(this_object));
        // Constructors retain their receiver even when the body never reads this.
        context.this_value.set(Value::from_object(this_object));
    } else {
        context.caller_is_derived_construct.set(true);
    }
    SlowPathControl::ENTER_FRAME
}

pub(crate) fn call_construct_impl(
    vm: &Vm,
    pc: u32,
    instruction: &op::CallConstruct,
    values: &mut op::CallConstructValues,
    arguments: &[Value],
) -> SlowPathControl {
    feedback::record_call(
        vm,
        instruction.call_feedback,
        values.callee,
        call_feedback_flags::SAW_CONSTRUCT,
    );
    let callee = values.callee;
    // NB: Class constructors cannot be called but may still run in an inline frame for a construct.
    if let Some(function) = value_as_ecmascript_function_object(callee)
        && (function.can_inline_call() || function.is_class_constructor())
        && callee.is_constructor()
        && vm.is_in_current_realm(function.as_function_object_gc())
        // NB: Taken before anything allocates: a collection could flush the code of the function otherwise, which this
        //     local keeps from happening (see `bytecode::flushing`).
        && let Some(executable) = function.bytecode_executable()
        && match function.constructor_kind() {
            ConstructorKind::Base => true,
            ConstructorKind::Derived => executable.code().returns_object_from_super
                && !function.shared_data().function_environment_has_this_binding(),
        }
    {
        return enter_inline_constructor(
            vm,
            pc,
            function,
            executable,
            function.as_function_object_gc(),
            arguments,
            pc + instruction.length(),
            instruction.dst.0.into(),
        );
    }
    values.dst = asm_try!(
        vm,
        pc,
        execute_call_with_arguments(CallType::Construct, vm, values.callee, Value::UNDEFINED, arguments)
    );
    feedback::record_call_value(vm, instruction.call_feedback, values.dst);
    SlowPathControl::continue_at(pc + instruction.length())
}

pub fn call_construct_with_argument_array(
    vm: &Vm,
    pc: u32,
    instruction: &op::CallConstructWithArgumentArray,
    values: &mut op::CallConstructWithArgumentArrayValues,
) -> SlowPathControl {
    feedback::record_call(
        vm,
        instruction.call_feedback,
        values.callee,
        call_feedback_flags::SAW_CONSTRUCT,
    );
    values.dst = asm_try!(
        vm,
        pc,
        call_with_argument_array_impl(
            CallType::Construct,
            vm,
            values.callee,
            Value::UNDEFINED,
            values.arguments,
        )
    );
    feedback::record_call_value(vm, instruction.call_feedback, values.dst);
    SlowPathControl::continue_at(pc + op::CallConstructWithArgumentArray::LENGTH)
}

// 13.3.7.1 Runtime Semantics: Evaluation, https://tc39.es/ecma262/#sec-super-keyword-runtime-semantics-evaluation
// SuperCall : super Arguments
pub fn super_call_with_spread_arguments(
    vm: &Vm,
    pc: u32,
    instruction: &op::SuperCallWithArgumentArray,
    values: &mut op::SuperCallWithArgumentArrayValues,
) -> SlowPathControl {
    let control = super_call_with_argument_array(vm, pc, instruction, values);
    finish_call(vm, control)
}

/// Steps 1, 2, 5 and 6 for a spread call. The preceding instructions
/// already iterated the arguments and put the results in an array.
pub fn super_call_with_argument_array(
    vm: &Vm,
    pc: u32,
    instruction: &op::SuperCallWithArgumentArray,
    values: &mut op::SuperCallWithArgumentArrayValues,
) -> SlowPathControl {
    let argument_array = as_array_exotic_object(values.arguments);
    let argument_count = argument_array.indexed_array_like_size();
    // Give small packed argument lists the same chance to enter an
    // inline frame as arguments that came from operands. Take a copy
    // before creating the receiver, which can run arbitrary code.
    if argument_count == 0
        || (argument_count as usize <= ArgumentStorage::INLINE_CAPACITY
            && argument_array.indexed_storage_kind() == IndexedStorageKind::Packed
            && argument_count == argument_array.indexed_packed_element_count())
    {
        let mut storage = ArgumentStorage::empty();
        if argument_count != 0 {
            storage.fill(vm, argument_count as usize, |slots| {
                argument_array.copy_indexed_packed_elements(slots);
            });
        }
        let arguments = storage.values();
        return super_call_with_arguments(
            vm,
            pc,
            pc + op::SuperCallWithArgumentArray::LENGTH,
            instruction.dst.0.into(),
            values.super_constructor,
            &arguments,
            instruction.call_feedback,
            &mut values.dst,
        );
    }

    feedback::record_call(
        vm,
        instruction.call_feedback,
        values.super_constructor,
        call_feedback_flags::SAW_CONSTRUCT,
    );
    let result = asm_try!(
        vm,
        pc,
        construct_for_super_call(vm, values.super_constructor, argument_count, |slots| {
            fill_from_array(slots, argument_array);
        })
    );
    values.dst = Value::from_object(result);
    feedback::record_call_value(vm, instruction.call_feedback, values.dst);
    SlowPathControl::continue_at(pc + op::SuperCallWithArgumentArray::LENGTH)
}

/// Steps 1, 2, 5 and 6 of the evaluation of `super(...)` for a SuperCall instruction, whose arguments are operands. A
/// BindThisFromSuperCall instruction does the rest once the super constructor returned into the destination.
pub fn super_call(
    vm: &Vm,
    pc: u32,
    instruction: &op::SuperCall,
    values: &mut op::SuperCallValues,
    arguments: &[Value],
) -> SlowPathControl {
    let control = super_call_with_arguments(
        vm,
        pc,
        pc + instruction.length(),
        instruction.dst.0.into(),
        values.super_constructor,
        arguments,
        instruction.call_feedback,
        &mut values.dst,
    );
    finish_call(vm, control)
}

/// Steps 1, 2, 5 and 6 of the evaluation of `super(...)` for the SuperCallWithForwardedArguments instruction of a
/// default derived constructor, which passes on the arguments of the running frame.
pub fn super_call_with_forwarded_arguments(
    vm: &Vm,
    pc: u32,
    instruction: &op::SuperCallWithForwardedArguments,
    values: &mut op::SuperCallWithForwardedArgumentsValues,
) -> SlowPathControl {
    let frame = vm.running_execution_context_ref();
    let mut storage = ArgumentStorage::empty();
    storage.fill_from_passed_arguments(vm, frame);
    let arguments = storage.values();
    let control = super_call_with_arguments(
        vm,
        pc,
        pc + op::SuperCallWithForwardedArguments::LENGTH,
        instruction.dst.0.into(),
        values.super_constructor,
        &arguments,
        instruction.call_feedback,
        &mut values.dst,
    );
    finish_call(vm, control)
}

/// Steps 1, 2, 5 and 6 of the evaluation of `super(...)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn super_call_with_arguments(
    vm: &Vm,
    pc: u32,
    return_pc: u32,
    dst_raw: u32,
    super_constructor: Value,
    arguments: &[Value],
    call_feedback: u16,
    dst: &mut Value,
) -> SlowPathControl {
    feedback::record_call(vm, call_feedback, super_constructor, call_feedback_flags::SAW_CONSTRUCT);

    // OPTIMIZATION: An ordinary ECMAScript super constructor runs in an inline frame, like the construct fast path
    //               does. BindThisFromSuperCall checks the value the frame returns.
    if let Some(function) = value_as_ecmascript_function_object(super_constructor)
        && function.kind() == FunctionKind::Normal
        && super_constructor.is_constructor()
        && vm.is_in_current_realm(function.as_function_object_gc())
        // NB: The frame of such a derived constructor returns its this value for undefined (see
        //     ExecutionContext::caller_is_derived_construct).
        && (function.constructor_kind() == ConstructorKind::Base
            || !function.shared_data().function_environment_has_this_binding())
        // NB: Taken before anything allocates: a collection could flush the code of the function otherwise, which this
        //     local keeps from happening (see `bytecode::flushing`).
        && let Some(executable) = function.bytecode_executable()
    {
        let new_target = vm.get_new_target();
        assert!(new_target.is_object());
        let new_target = new_target.as_function();
        return enter_inline_constructor(vm, pc, function, executable, new_target, arguments, return_pc, dst_raw);
    }

    let argument_count = argument_count_of(arguments.len());
    let result = asm_try!(
        vm,
        pc,
        construct_for_super_call(vm, super_constructor, argument_count, |slots| {
            fill_from_values(slots, arguments);
        })
    );
    *dst = Value::from_object(result);
    feedback::record_call_value(vm, call_feedback, *dst);
    SlowPathControl::continue_at(return_pc)
}

/// Steps 7 to 12 of the evaluation of `super(...)` (without step 12 if the constructor has instructions for it), after a
/// SuperCall instruction, for the value the super constructor returned. An inline frame of a derived super constructor
/// returns its this value (empty if super() was never called in it) for undefined, or what it returned otherwise, which
/// steps 12 to 17 of its [[Construct]] check here.
pub fn bind_this_from_super_call(
    vm: &Vm,
    pc: u32,
    instruction: &op::BindThisFromSuperCall,
    values: &mut op::BindThisFromSuperCallValues,
) -> SlowPathControl {
    let result = values.result;
    if !result.is_object() {
        if result.is_empty() {
            return throw_error(
                vm,
                pc,
                ErrorKind::ReferenceError,
                ErrorType::ThisHasNotBeenInitialized,
                &[],
            );
        }
        return throw_error(
            vm,
            pc,
            ErrorKind::TypeError,
            ErrorType::DerivedConstructorReturningInvalidValue,
            &[],
        );
    }
    let result = result.as_object();
    let function = match bind_this_to_super_call_result(vm, pc, result) {
        Ok(function) => function,
        Err(control) => return control,
    };
    if instruction.initializes_instance_elements {
        // 12. Perform ? InitializeInstanceElements(result, funcObj).
        asm_try!(vm, pc, result.initialize_instance_elements(vm, function));
    }
    SlowPathControl::continue_at(pc + op::BindThisFromSuperCall::LENGTH)
}

/// Steps 1, 2, 5 and 6 of the evaluation of `super(...)`: constructs with the super constructor and the new target of
/// the running function through the generic [[Construct]], with `fill_arguments` writing the arguments.
fn construct_for_super_call(
    vm: &Vm,
    super_constructor: Value,
    argument_count: u32,
    fill_arguments: impl FnOnce(&[Cell<Value>]),
) -> ThrowCompletionOr<Gc<Object>> {
    // 1. Let newTarget be GetNewTarget().
    let new_target = vm.get_new_target();
    // 2. Assert: newTarget is a constructor.
    assert!(new_target.is_object());

    // 5. If IsConstructor(superCtor) is false, throw a TypeError exception.
    if !super_constructor.is_constructor() {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::NotAConstructor,
            &[&"Super constructor"],
        );
    }

    // 6. Let result be ? Construct(superCtor, argList, newTarget).
    let function = super_constructor.as_function();
    with_callee_context(vm, function, argument_count, fill_arguments, |callee_context| {
        internal_construct(vm, function, callee_context, new_target.as_function())
    })
}

/// Steps 7 to 11 of the evaluation of `super(...)` for `result`, what the super constructor returned. Returns the
/// constructor, or the control of a thrown exception.
fn bind_this_to_super_call_result(
    vm: &Vm,
    pc: u32,
    result: Gc<Object>,
) -> Result<Gc<EcmascriptFunctionObject>, SlowPathControl> {
    if let Some(function) = function_with_frame_as_this_environment(vm) {
        // OPTIMIZATION: BindThisValue() of the function environment, for a running function whose frame answers for
        //               it. The empty this value of the frame means that the binding is not initialized.
        let frame = vm.running_execution_context_ref();
        if !frame.this_value.get().is_empty() {
            return Err(throw_error(
                vm,
                pc,
                ErrorKind::ReferenceError,
                ErrorType::ThisIsAlreadyInitialized,
                &[],
            ));
        }
        frame.this_value.set(Value::from_object(result));
        Ok(function)
    } else {
        // 7. Let thisER be GetThisEnvironment().
        // 8. Assert: thisER is a Function Environment Record.
        let this_environment = get_this_environment(vm)
            .downcast::<FunctionEnvironment>()
            .expect("super() runs in a function environment");
        // 9. Perform ? BindThisValue(thisER, result).
        if let Err(throw) = this_environment.bind_this_value(vm, Value::from_object(result)) {
            return Err(handle_asm_exception(vm, pc, throw.value()));
        }
        // 10. Let funcObj be thisER.[[FunctionObject]].
        // 11. Assert: funcObj is an ECMAScript function object.
        Ok(as_ecmascript_function_object(this_environment.function_object())
            .expect("super() runs in an ECMAScript function"))
    }
}

/// Step 3.a of DefineField, for the field at an index of the running class constructor.
pub fn call_field_initializer(
    vm: &Vm,
    pc: u32,
    instruction: &op::CallFieldInitializer,
    values: &mut op::CallFieldInitializerValues,
) -> SlowPathControl {
    let initializer = field_initializer(vm, instruction.index);
    let return_pc = pc + op::CallFieldInitializer::LENGTH;
    if try_push_call_frame(
        vm,
        pc,
        initializer,
        values.object,
        &[],
        return_pc,
        instruction.dst.0.into(),
    ) {
        return start_inline_frame(vm);
    }
    values.dst = asm_try!(
        vm,
        pc,
        execute_call_with_arguments(CallType::Call, vm, Value::from_object(initializer), values.object, &[])
    );
    SlowPathControl::continue_at(return_pc)
}

/// The initializer of the field at `index` of the running class constructor.
pub(crate) fn field_initializer(vm: &Vm, index: u32) -> Gc<EcmascriptFunctionObject> {
    let ClassFieldInitializer::Function(initializer) = running_class_constructor(vm).field(index as usize).initializer
    else {
        unreachable!("the field has an initializer to call");
    };
    initializer
}

/// Records the function a call of a builtin written in JavaScript passes it as its first argument, which the builtins
/// that take callbacks call back, as the call site's forwarded call.
pub(crate) fn record_callback(
    vm: &Vm,
    frame: &ExecutionContext,
    pc: u32,
    builtin: Gc<NativeJavaScriptBackedFunction>,
    arguments: &[Value],
) {
    let Some(callback) = arguments.first().filter(|callback| callback.is_function()) else {
        return;
    };
    feedback::record_forwarded_call(
        vm,
        frame,
        pc,
        builtin.upcast::<CellHeader>(),
        callback.as_cell(),
        CallFeedbackForwarding::Callback,
        0,
    );
}

/// `value` as a builtin written in JavaScript, if it is one.
pub(crate) fn value_as_native_javascript_backed_function(value: Value) -> Option<Gc<NativeJavaScriptBackedFunction>> {
    if !value.is_object() {
        return None;
    }
    value.as_object().downcast::<NativeJavaScriptBackedFunction>()
}

// Try to inline a JS-to-JS call by building the callee frame through the
// shared VM::push_inline_frame() helper. Returns whether the callee frame
// was pushed; if not, the caller keeps handling the Call itself.
pub fn try_inline_call(vm: &Vm, pc: u32, instruction: &op::Call, values: &op::CallValues, arguments: &[Value]) -> bool {
    let callee = values.callee;
    let Some(callee_function) = value_as_ecmascript_function_object(callee) else {
        return false;
    };

    let return_pc = pc + instruction.length();
    try_push_call_frame(
        vm,
        pc,
        callee_function,
        values.this_value,
        arguments,
        return_pc,
        instruction.dst.0.into(),
    )
}

/// Pushes an inline frame for a call at `pc` of `function`, if it can have one. Returns whether it did.
fn try_push_call_frame(
    vm: &Vm,
    pc: u32,
    function: Gc<EcmascriptFunctionObject>,
    this_value: Value,
    arguments: &[Value],
    return_pc: u32,
    dst: u32,
) -> bool {
    if !(function.can_inline_call() || function.can_inline_async_call())
        || !vm.is_in_current_realm(function.as_function_object_gc())
    {
        return false;
    }

    // NB: Stack traces show the caller at its program counter.
    vm.running_execution_context_ref().program_counter.set(pc);
    vm.push_inline_frame(
        function,
        function.inline_call_executable(),
        arguments,
        return_pc,
        dst,
        this_value,
        None,
        false,
    )
    .is_some()
}

pub fn set_function_name(vm: &Vm, pc: u32, values: &mut op::SetFunctionNameValues) -> SlowPathControl {
    let function = value_as_ecmascript_function_object(values.function);
    let Some(function) = function.filter(|function| function.name().is_empty()) else {
        return SlowPathControl::continue_at(pc + op::SetFunctionName::LENGTH);
    };

    let property_key = asm_try!(vm, pc, values.name.to_property_key(vm));
    function.set_inferred_name(vm, &ClassElementName::PropertyKey(property_key), None);
    SlowPathControl::continue_at(pc + op::SetFunctionName::LENGTH)
}

pub fn create_rest_params(
    vm: &Vm,
    pc: u32,
    instruction: &op::CreateRestParams,
    values: &mut op::CreateRestParamsValues,
) -> SlowPathControl {
    // OPTIMIZATION: Code that only spreads its rest parameter into a call passes on the arguments of the frame there,
    //               so the argument slot keeps the first of them (see call_with_spread_of_rest_parameter()).
    let context = vm.running_execution_context_ref();
    if vm.current_executable().rest_parameter_is_only_forwarded() {
        values.dst = context.arguments()[instruction.rest_index as usize].get();
        return SlowPathControl::continue_at(pc + op::CreateRestParams::LENGTH);
    }
    let realm = vm.current_realm().expect("there is a current realm");
    let array = Array::create_with_elements(vm, realm, |defer_gc| {
        NewElements::from_values(vm, defer_gc, rest_parameter_values(context, instruction.rest_index))
    });
    values.dst = Value::from_object(array);
    SlowPathControl::continue_at(pc + op::CreateRestParams::LENGTH)
}

pub fn create_arguments(
    vm: &Vm,
    pc: u32,
    instruction: &op::CreateArguments,
    values: &mut op::CreateArgumentsValues,
) -> SlowPathControl {
    let context = vm.running_execution_context_ref();
    let function = context
        .function
        .get()
        .expect("an arguments object is created for a function");
    let arguments = context.arguments();
    let environment = context
        .lexical_environment
        .get()
        .expect("a function runs in an environment");

    let passed_arguments = &arguments[..context.passed_argument_count.get() as usize];
    let arguments_object = if instruction.kind == ArgumentsKind::Mapped as u8 {
        let shared_data = as_ecmascript_function_object(function)
            .expect("only ECMAScript functions have mapped arguments objects")
            .shared_data();
        create_mapped_arguments_object(vm, function, shared_data, passed_arguments, environment)
    } else {
        create_unmapped_arguments_object(vm, passed_arguments)
    };

    if instruction.dst.get().is_some() {
        values.dst = Value::from_object(arguments_object);
        return SlowPathControl::continue_at(pc + op::CreateArguments::LENGTH);
    }

    let arguments_name = NAMES.arguments.as_string();
    environment
        .initialize_binding(
            vm,
            arguments_name,
            Value::from_object(arguments_object),
            InitializeBindingHint::Normal,
        )
        .must();
    SlowPathControl::continue_at(pc + op::CreateArguments::LENGTH)
}

/// `arguments[index]` of a function without an arguments object, for an index that is not one of a passed argument as
/// an int32. The own properties of an arguments object and properties it would not find at all are read without one;
/// anything else looks the property up on an arguments object made for this one read.
pub fn get_argument(
    vm: &Vm,
    pc: u32,
    instruction: &op::GetArgument,
    values: &mut op::GetArgumentValues,
) -> SlowPathControl {
    let property_key = asm_try!(vm, pc, values.index.to_property_key(vm));
    let context = vm.running_execution_context_ref();
    let passed_arguments = &context.arguments()[..context.passed_argument_count.get() as usize];
    let is_mapped = instruction.kind == ArgumentsKind::Mapped as u8;
    let function = || {
        context
            .function
            .get()
            .expect("an arguments object is created for a function")
    };
    let realm = vm.current_realm().expect("there is a current realm");
    let own_value = if property_key.is_number() {
        match passed_arguments.get(property_key.as_number() as usize) {
            Some(argument) => Some(argument.get()),
            None => object_prototype_value(vm, realm, &property_key),
        }
    } else if property_key == NAMES.length {
        Some(Value::from_f64(passed_arguments.len() as f64))
    } else if property_key == NAMES.callee {
        // NB: The callee of an unmapped arguments object is an accessor that throws, which the object made below runs.
        is_mapped.then(|| Value::from_object(function()))
    } else if property_key == PropertyKey::from(vm.well_known_symbols().iterator) {
        Some(Value::from_object(
            realm.intrinsics().array_prototype_values_function(vm),
        ))
    } else {
        object_prototype_value(vm, realm, &property_key)
    };
    if let Some(value) = own_value {
        values.dst = value;
        return SlowPathControl::continue_at(pc + op::GetArgument::LENGTH);
    }
    // FIXME: An accessor on %Object.prototype% gets a new unmapped arguments object as `this` at each read, not one
    //        object for the whole call, and what it writes to that object (such as `this[0]` or `this.length`) does
    //        not reach later reads of `arguments` or, in a function with mapped arguments, the parameters.
    let arguments_object = create_unmapped_arguments_object(vm, passed_arguments);
    if is_mapped {
        arguments_object.define_direct_property(
            vm,
            &NAMES.callee,
            Value::from_object(function()),
            PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE),
        );
    }
    values.dst = asm_try!(vm, pc, arguments_object.get(vm, &property_key));
    SlowPathControl::continue_at(pc + op::GetArgument::LENGTH)
}

/// What a lookup of `property_key`, which is no own property, gets from %Object.prototype% of `realm`, the prototype of
/// an arguments object, whose own prototype is null: undefined without the property, the value of a data property, and
/// `None` for an accessor, which needs a receiver.
fn object_prototype_value(vm: &Vm, realm: Gc<Realm>, property_key: &PropertyKey) -> Option<Value> {
    match realm.object_prototype().storage_get(vm, property_key) {
        None => Some(Value::UNDEFINED),
        Some(entry) if !entry.value.is_accessor() => Some(entry.value),
        Some(_) => None,
    }
}

pub fn new_function(
    vm: &Vm,
    pc: u32,
    instruction: &op::NewFunction,
    values: &mut op::NewFunctionValues,
) -> SlowPathControl {
    let home_object = instruction.home_object.get().map(|_| values.home_object);
    values.dst = new_function_object(vm, instruction.shared_function_data_index.into(), home_object);
    SlowPathControl::continue_at(pc + op::NewFunction::LENGTH)
}

pub fn new_function_wide(
    vm: &Vm,
    pc: u32,
    instruction: &op::NewFunctionWide,
    values: &mut op::NewFunctionWideValues,
) -> SlowPathControl {
    let home_object = instruction.home_object.get().map(|_| values.home_object);
    values.dst = new_function_object(vm, instruction.shared_function_data_index, home_object);
    SlowPathControl::continue_at(pc + op::NewFunctionWide::LENGTH)
}

/// The function object of a NewFunction, for the function at `shared_function_data_index` of the running executable.
fn new_function_object(vm: &Vm, shared_function_data_index: u32, home_object: Option<Value>) -> Value {
    let shared_data = vm.current_executable().shared_function_data(shared_function_data_index);
    let realm = vm.current_realm().expect("there is a current realm");

    let function = if let Some(home_object) = home_object {
        EcmascriptFunctionObject::create_method(
            vm,
            realm,
            shared_data,
            vm.lexical_environment(),
            vm.running_execution_context_ref().private_environment(),
            home_object.as_object(),
        )
    } else {
        EcmascriptFunctionObject::create_from_function_data(
            vm,
            realm,
            shared_data,
            vm.lexical_environment(),
            vm.running_execution_context_ref().private_environment(),
        )
    };

    Value::from_object(function)
}

/// Handles an exception a raw native function the interpreter called threw.
pub fn handle_raw_native_exception(vm: &Vm, exception: Value) -> SlowPathControl {
    let callee_frame = vm.running_execution_context_ref();
    assert!(!callee_frame.caller_frame.get().is_null());

    // Raw-native asm calls keep their callee frame off the VM execution
    // context stack, so we have to unwind it manually before exception
    // dispatch. Match VM::handle_exception()'s inline-frame semantics by
    // probing the caller with a PC inside the Call instruction.
    let caller_pc = callee_frame.caller_return_pc.get();
    // NB: The native function ran in its own realm, which may be another one than its caller's. Its frame keeps the
    //     realm that was current when it was entered.
    vm.head.current_realm.set(callee_frame.realm_without_function.get());
    vm.unwind_inline_frame_for_exception();
    handle_asm_exception(vm, caller_pc - 1, exception)
}

/// The argument values of a call, which it keeps alive: few enough on the stack, which the garbage collector scans,
/// and others in a rooted list.
///
/// NB: The argument values cannot stay alive in the slots of the calling frame: frames of inlined calls that compiled
///     code pushes for a call are not initialized, and the garbage collector does not visit their registers and locals.
pub(crate) struct ArgumentStorage<'vm> {
    inline: [Value; ArgumentStorage::INLINE_CAPACITY],
    count: usize,
    rooted: Option<MarkedVec<'vm, Value>>,
}

impl<'vm> ArgumentStorage<'vm> {
    const INLINE_CAPACITY: usize = 16;

    /// Storage without values, which `fill()` puts in. They go in where the storage is, and not into storage that is
    /// moved there: a move leaves its source behind on the stack, where nothing clears it (see `drop()`).
    pub(crate) fn empty() -> Self {
        Self {
            inline: [Value::UNDEFINED; Self::INLINE_CAPACITY],
            count: 0,
            rooted: None,
        }
    }

    pub(crate) fn fill_from(&mut self, vm: &'vm Vm, values: impl ExactSizeIterator<Item = Value>) {
        self.fill(vm, values.len(), |slots| {
            for (slot, value) in slots.iter_mut().zip(values) {
                *slot = value;
            }
        });
    }

    /// Takes the arguments passed to the frame `frame`.
    pub(crate) fn fill_from_passed_arguments(&mut self, vm: &'vm Vm, frame: &ExecutionContext) {
        let passed_arguments = &frame.arguments()[..frame.passed_argument_count.get() as usize];
        self.fill_from(vm, passed_arguments.iter().map(|argument| argument.get()));
    }

    /// Takes `count` values, which `fill` writes into the slots it gets. Nothing may collect garbage while it does.
    pub(crate) fn fill(&mut self, vm: &'vm Vm, count: usize, fill: impl FnOnce(&mut [Value])) {
        debug_assert!(self.count == 0 && self.rooted.is_none(), "the storage is filled once");
        self.count = count;
        if count <= Self::INLINE_CAPACITY {
            fill(&mut self.inline[..count]);
        } else {
            let rooted = MarkedVec::with_capacity(vm, count);
            rooted.resize(count, Value::UNDEFINED);
            fill(&mut rooted.values_mut());
            self.rooted = Some(rooted);
        }
    }

    /// Takes `count` values, which `element` gives by index, in order, and which may run code and collect garbage.
    /// Returns the exception it threw, if any; the values taken until then stay where `drop()` clears them.
    pub(crate) fn try_fill(
        &mut self,
        vm: &'vm Vm,
        count: usize,
        mut element: impl FnMut(usize) -> ThrowCompletionOr<Value>,
    ) -> ThrowCompletionOr<()> {
        debug_assert!(self.count == 0 && self.rooted.is_none(), "the storage is filled once");
        self.count = count;
        if count <= Self::INLINE_CAPACITY {
            for index in 0..count {
                self.inline[index] = element(index)?;
            }
            return Ok(());
        }
        let rooted = self.rooted.insert(MarkedVec::with_capacity(vm, count));
        for index in 0..count {
            rooted.push(element(index)?);
        }
        Ok(())
    }

    pub(crate) fn values(&self) -> ValueSlice<'_> {
        match &self.rooted {
            Some(rooted) => ValueSlice::Rooted(rooted.values()),
            None => ValueSlice::Borrowed(&self.inline[..self.count]),
        }
    }
}

impl Drop for ArgumentStorage<'_> {
    /// Clears the values on the stack once the call is done with them. The garbage collector scans the stack
    /// conservatively, and frames that do not initialize all of their slots come to lie over this one later: a value
    /// left behind would keep its cell alive for as long as such a frame is there.
    fn drop(&mut self) {
        if self.rooted.is_some() {
            return;
        }
        for slot in &mut self.inline[..self.count] {
            // NB: The writes are volatile so that they are not taken for dead stores.
            // SAFETY: The slot is a valid, aligned value of this storage.
            unsafe { core::ptr::write_volatile(slot, Value::UNDEFINED) };
        }
    }
}
