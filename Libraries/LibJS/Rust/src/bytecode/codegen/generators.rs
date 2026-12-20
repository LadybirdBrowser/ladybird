/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Yield, await and yield*, and disposing of resources, which can take awaiting.

use libjs_abi::CompletionType;
use libjs_abi::GetIteratorMode;

use crate::ast::BinaryOp;
use crate::bytecode::instruction::typed as op;
use crate::bytecode::operand::*;
use crate::utf16::Utf16View;

use super::context::Generator;
use super::stream::Exit;
use super::stream::OpenIterator;

// Vm::resume_suspended_bytecode puts the completion in these slots. They hold until the next suspension.
const RESUME_TYPE: Operand = Operand::register(Register::ACCUMULATOR);
const RESUME_VALUE: Operand = Operand::register(Register::RETURN_VALUE);

fn jump_if_resumed_with(
    generator: &mut Generator<'_>,
    completion_type: CompletionType,
    true_target: Label,
    false_target: Label,
) {
    let kind = generator.context.constants.add_i32(completion_type as i32);
    generator.emit_comparison_jump(BinaryOp::StrictlyEquals, RESUME_TYPE, kind, true_target, false_target);
}

/// A return through an async iterator close can suspend again before it returns the value.
fn return_from_yield(generator: &mut Generator<'_>) {
    let value = if generator.is_in_async_generator_function() {
        let saved = generator.held_register();
        generator.emit_mov(saved, RESUME_VALUE);
        saved
    } else {
        RESUME_VALUE
    };
    generator.emit_exit(Exit::Return, value);
}

/// Emit a property access by a name of the iteration protocol, which is not "length".
fn emit_get_by_known_name(generator: &mut Generator<'_>, dst: Operand, base: Operand, name: Utf16View<'_>) {
    let key = generator.intern_property_key_text(name);
    let cache = generator.next_property_lookup_cache();
    generator.put(op::GetById {
        dst,
        base,
        property: key,
        cache,
    });
}

/// Awaits `argument`, throwing on rejection. The result is valid until the next suspension.
pub(super) fn generate_await_of_value(generator: &mut Generator<'_>, argument: Operand) -> Operand {
    if generator.is_stream_dead() {
        return RESUME_VALUE;
    }
    generator.suspend(op::Await { argument });
    let normal_block = generator.new_label();
    let throw_block = generator.new_label();
    jump_if_resumed_with(generator, CompletionType::Normal, normal_block, throw_block);

    generator.bind_label(throw_block);
    generator.put(op::Throw { src: RESUME_VALUE });

    generator.bind_label(normal_block);
    RESUME_VALUE
}

/// Generate bytecode that yields `value`, and goes on with what the generator gets resumed with.
pub(super) fn generate_yield_of_value(generator: &mut Generator<'_>, value: Operand, is_yield_from: bool) -> Operand {
    // NB: Binding the labels of a yield* would make the code after an unreachable one reachable.
    if generator.is_stream_dead() {
        return RESUME_VALUE;
    }
    if is_yield_from {
        return generate_yield_from(generator, value);
    }

    if generator.is_in_async_generator_function() {
        let awaited = generate_await_of_value(generator, value);
        generate_async_generator_yield(generator, awaited);
    } else {
        generator.suspend(op::Yield { value });
    }

    let normal_block = generator.new_label();
    let throw_cont = generator.new_label();
    jump_if_resumed_with(generator, CompletionType::Normal, normal_block, throw_cont);

    let throw_value_block = generator.new_label();
    let return_value_block = generator.new_label();

    generator.bind_label(throw_cont);
    jump_if_resumed_with(generator, CompletionType::Throw, throw_value_block, return_value_block);

    generator.bind_label(throw_value_block);
    generator.put(op::Throw { src: RESUME_VALUE });

    generator.bind_label(return_value_block);
    return_from_yield(generator);

    generator.bind_label(normal_block);
    RESUME_VALUE
}

/// Yield* (yield from) delegation.
///
/// Implements the iterator delegation protocol from
/// https://tc39.es/ecma262/#sec-generator-function-definitions-runtime-semantics-evaluation
///
/// The delegating generator forwards next/throw/return to the inner iterator.
fn generate_yield_from(generator: &mut Generator<'_>, value: Operand) -> Operand {
    let is_async = generator.is_in_async_generator_function();

    // 5. Let _iteratorRecord_ be ? GetIterator(_value_, _genKind_).
    // 6. Let _iterator_ be _iteratorRecord_.[[Iterator]].
    let iterator = generator.held_register();
    let next_method = generator.held_register();
    let inner_result = generator.held_register();
    let done = generator.held_register();
    let return_value = generator.held_register();
    // NB: Not in fast array mode, as yield* passes the iterator to calls of its methods.
    let mode = if is_async {
        GetIteratorMode::Async
    } else {
        GetIteratorMode::Sync
    } as u8;
    let cache = generator.next_property_lookup_cache();
    let keyed_feedback = generator.next_keyed_feedback();
    generator.put(op::GetIterator {
        dst_iterator_object: iterator,
        dst_iterator_next: next_method,
        // NB: The iterator of yield* is never done before its first step, and `done` gets written before it is read.
        dst_iterator_done: done,
        iterable: value,
        mode,
        cache,
        keyed_feedback,
    });

    // 7. Let _received_ be NormalCompletion(*undefined*).
    // NB: The first iteration of the loop is known to take the normal branch, so received.[[Type]] is only read once
    //     the generator is resumed.
    let undef = generator.context.constants.add_undefined();
    generator.emit_mov(RESUME_VALUE, undef);

    // 8. Repeat,
    let loop_end_block = generator.new_label();
    let type_is_normal_block = generator.new_label();
    let is_type_throw_block = generator.new_label();

    // =========================================================================
    // a. If _received_ is a normal completion, then
    // =========================================================================
    generator.bind_label(type_is_normal_block);
    // NB: Each branch ends by yielding, throwing or leaving the loop, so the registers that it holds do not outlive it.
    let branch_registers = generator.hold_registers();

    // i. Let _innerResult_ be ? Call(_iteratorRecord_.[[NextMethod]], _iteratorRecord_.[[Iterator]], « _received_.[[Value]] »).
    generator.put_call(inner_result, next_method, iterator, &[RESUME_VALUE]);

    let inner_result_received_block = generator.new_label();
    generator.bind_label(inner_result_received_block);

    // ii. If _genKind_ is ~async~, set _innerResult_ to ? Await(_innerResult_).
    if is_async {
        let awaited = generate_await_of_value(generator, inner_result);
        generator.emit_mov(inner_result, awaited);
    }

    // iii. If _innerResult_ is not an Object, throw a *TypeError* exception.
    generator.put(op::ThrowIfNotObject { src: inner_result });

    // iv. Let _done_ be ? IteratorComplete(_innerResult_).
    emit_get_by_known_name(generator, done, inner_result, utf16!("done").into());

    // v. If _done_ is *true*, then
    //    1. Return ? IteratorValue(_innerResult_).
    let inner_result_not_done_block = generator.new_label();
    generator.jump_unless(done, inner_result_not_done_block);
    emit_get_by_known_name(generator, return_value, inner_result, utf16!("value").into());
    generator.jump(loop_end_block);

    // vi. If _genKind_ is ~async~, set _received_ to Completion(AsyncGeneratorYield(? IteratorValue(_innerResult_))).
    // vii. Else, set _received_ to Completion(GeneratorYield(_innerResult_)).
    generator.bind_label(inner_result_not_done_block);
    if is_async {
        let current_value = generator.held_register();
        emit_get_by_known_name(generator, current_value, inner_result, utf16!("value").into());
        generate_async_generator_yield(generator, current_value);
    } else {
        generator.suspend(op::YieldIteratorResult { value: inner_result });
    }
    generator.release_held_registers(branch_registers);
    jump_if_resumed_with(
        generator,
        CompletionType::Normal,
        type_is_normal_block,
        is_type_throw_block,
    );

    // =========================================================================
    // b. Else if _received_ is a throw completion, then
    // =========================================================================
    generator.bind_label(is_type_throw_block);
    let type_is_throw_block = generator.new_label();
    let type_is_return_block = generator.new_label();
    jump_if_resumed_with(
        generator,
        CompletionType::Throw,
        type_is_throw_block,
        type_is_return_block,
    );

    generator.bind_label(type_is_throw_block);
    let branch_registers = generator.hold_registers();

    // i. Let _throw_ be ? GetMethod(_iterator_, *"throw"*).
    let throw_method = generator.held_register();
    let throw_method_defined_block = generator.new_label();
    let throw_method_undefined_block = generator.new_label();
    generator.put_get_method(
        throw_method,
        iterator,
        utf16!("throw").into(),
        throw_method_undefined_block,
        throw_method_defined_block,
    );

    // ii. If _throw_ is not *undefined*, then
    generator.bind_label(throw_method_defined_block);

    // 1. Let _innerResult_ be ? Call(_throw_, _iterator_, « _received_.[[Value]] »).
    generator.put_call(inner_result, throw_method, iterator, &[RESUME_VALUE]);

    // 3. NOTE: Exceptions from the inner iterator `throw` method are propagated. Normal completions from an inner `throw` method are processed similarly to an inner `next`.
    // NB: Steps 2 and 4 to 8 are steps a.ii to a.vii.
    generator.jump(inner_result_received_block);

    // iii. Else,
    // 1. NOTE: If _iterator_ does not have a `throw` method, this throw is going to terminate the `yield*` loop. But first we need to give _iterator_ a chance to clean up.
    generator.bind_label(throw_method_undefined_block);

    // 2. Let _closeCompletion_ be NormalCompletion(~empty~).
    // 3. If _genKind_ is ~async~, perform ? AsyncIteratorClose(_iteratorRecord_, _closeCompletion_).
    // 4. Else, perform ? IteratorClose(_iteratorRecord_, _closeCompletion_).
    let outer_handler = generator.handler();
    let iterator_record = OpenIterator {
        object: iterator,
        next: next_method,
        outer_handler,
        is_async,
    };
    let after_close = generator.new_label();
    generator.put_iterator_close(iterator_record, None, after_close);
    generator.bind_label(after_close);

    // 5. NOTE: The next step throws a *TypeError* to indicate that there was a `yield*` protocol violation: _iterator_ does not have a `throw` method.
    // 6. Throw a *TypeError* exception.
    let exception = generator.held_register();
    let error_string =
        generator.intern_string_text(utf16!("yield* protocol violation: iterator must have a throw method").into());
    generator.put(op::NewTypeError {
        dst: exception,
        error_string,
    });
    generator.put(op::Throw { src: exception });
    generator.release_held_registers(branch_registers);

    // =========================================================================
    // c. Else,
    // i. Assert: _received_ is a return completion.
    // =========================================================================
    generator.bind_label(type_is_return_block);
    let branch_registers = generator.hold_registers();

    // ii. Let _return_ be ? GetMethod(_iterator_, *"return"*).
    let return_method = generator.held_register();
    let return_is_undefined_block = generator.new_label();
    let return_is_defined_block = generator.new_label();
    generator.put_get_method(
        return_method,
        iterator,
        utf16!("return").into(),
        return_is_undefined_block,
        return_is_defined_block,
    );

    // iii. If _return_ is *undefined*, then
    generator.bind_label(return_is_undefined_block);
    // 1. Let _receivedValue_ be _received_.[[Value]].
    // 2. If _genKind_ is ~async~, then
    //    a. Set _receivedValue_ to ? Await(_receivedValue_).
    if is_async {
        generate_await_of_value(generator, RESUME_VALUE);
    }
    // 3. Return ReturnCompletion(_receivedValue_).
    return_from_yield(generator);

    generator.bind_label(return_is_defined_block);

    // iv. Let _innerReturnResult_ be ? Call(_return_, _iterator_, « _received_.[[Value]] »).
    let inner_return_result = inner_result;
    generator.put_call(inner_return_result, return_method, iterator, &[RESUME_VALUE]);

    // v. If _genKind_ is ~async~, set _innerReturnResult_ to ? Await(_innerReturnResult_).
    if is_async {
        let awaited = generate_await_of_value(generator, inner_return_result);
        generator.emit_mov(inner_return_result, awaited);
    }

    // vi. If _innerReturnResult_ is not an Object, throw a *TypeError* exception.
    generator.put(op::ThrowIfNotObject {
        src: inner_return_result,
    });

    // vii. Let _done_ be ? IteratorComplete(_innerReturnResult_).
    emit_get_by_known_name(generator, done, inner_return_result, utf16!("done").into());

    // viii. If _done_ is *true*, then
    //       1. Let _returnedValue_ be ? IteratorValue(_innerReturnResult_).
    //       2. Return ReturnCompletion(_returnedValue_).
    // ix. If _genKind_ is ~async~, set _received_ to Completion(AsyncGeneratorYield(? IteratorValue(_innerReturnResult_))).
    // x. Else, set _received_ to Completion(GeneratorYield(_innerReturnResult_)).
    // NB: Steps ix and x are steps a.vi and a.vii.
    generator.jump_unless(done, inner_result_not_done_block);
    let inner_return_result_value = generator.held_register();
    emit_get_by_known_name(
        generator,
        inner_return_result_value,
        inner_return_result,
        utf16!("value").into(),
    );
    generator.emit_exit(Exit::Return, inner_return_result_value);
    generator.release_held_registers(branch_registers);

    // =========================================================================
    // Loop end: return the accumulated return_value.
    // =========================================================================
    generator.bind_label(loop_end_block);
    return_value
}

// 27.9.3.7 AsyncGeneratorUnwrapYieldResumption ( resumptionValue ), https://tc39.es/ecma262/#sec-asyncgeneratorunwrapyieldresumption
fn generate_async_generator_yield(generator: &mut Generator<'_>, value: Operand) {
    generator.suspend(op::Yield { value });

    // 1. If _resumptionValue_ is not a return completion, return ? _resumptionValue_.
    let continuation = generator.new_label();
    let return_block = generator.new_label();
    jump_if_resumed_with(generator, CompletionType::Return, return_block, continuation);

    // 2. Let _awaited_ be Completion(Await(_resumptionValue_.[[Value]])).
    generator.bind_label(return_block);
    // NB: A rejection must reach the yield continuation so yield* can forward it to the delegated iterator.
    generator.suspend(op::Await { argument: RESUME_VALUE });

    // 3. If _awaited_ is a throw completion, return ? _awaited_.
    let awaited_normal_block = generator.new_label();
    jump_if_resumed_with(generator, CompletionType::Throw, continuation, awaited_normal_block);

    // 4. Assert: _awaited_ is a normal completion.
    // 5. Return ReturnCompletion(_awaited_.[[Value]]).
    generator.bind_label(awaited_normal_block);
    let return_type = generator
        .context
        .constants
        .add_number(f64::from(CompletionType::Return as u8));
    generator.emit_mov(RESUME_TYPE, return_type);
    generator.bind_label(continuation);
}

/// Disposes of the resources in `stack`, which replaces the completion with a throw completion if a dispose method throws.
// https://tc39.es/ecma262/#sec-disposeresources
pub(super) fn emit_dispose_resources(
    generator: &mut Generator<'_>,
    kind: DisposableResourceKind,
    stack: Operand,
    completion_type: Operand,
    completion_value: Operand,
) {
    match kind {
        DisposableResourceKind::SyncDispose => {
            generator.put(op::DisposeResources {
                stack,
                completion_type,
                completion_value,
            });
        }
        DisposableResourceKind::AsyncDispose => {
            // NB: DisposeResources awaits between some of its steps here, so the bytecode performs it one step at a
            //     time, with an Await after each step that asks for one.
            let done = generator.held_register();
            let awaited_value = generator.held_register();
            let normal_type = generator
                .context
                .constants
                .add_number(f64::from(CompletionType::Normal as u8));
            let undefined = generator.context.constants.add_undefined();
            generator.emit_mov(RESUME_TYPE, normal_type);
            generator.emit_mov(RESUME_VALUE, undefined);

            let step_block = generator.new_label();
            let done_block = generator.new_label();
            generator.bind_label(step_block);
            generator.put(op::AsyncDisposeResourcesStep {
                done,
                awaited_value,
                stack,
                completion_type,
                completion_value,
                await_completion_type: RESUME_TYPE,
                await_completion_value: RESUME_VALUE,
            });
            generator.jump_if(done, done_block);
            generator.suspend(op::Await {
                argument: awaited_value,
            });
            generator.jump(step_block);

            generator.bind_label(done_block);
        }
    }
}
