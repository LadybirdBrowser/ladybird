/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Runs the instructions built as IR on many operand values and checks their results against the JS
//! semantics, and that every other operand value goes to the slow path
//! (whose fakes here produce `MARKER`).

use super::*;
use crate::builder::OperationInput;
use crate::bytecode::EnvironmentCoordinate;
use crate::ir::BinaryOp;
use crate::ir::Builtin;
use crate::ir::Comparison;
use crate::ir::Float64Function;
use crate::snapshot::KeyedFeedbackSnapshot;
use crate::snapshot::keyed_feedback_bits;
use ak::math;
use libjs_abi::keyed_property_cache;
use libjs_runtime_macros::jit_abi;
use std::cell::Cell;

/// What the fake slow paths here produce.
const MARKER: u64 = (value::UNDEFINED_TAG as u64) << 48 | 0xDEAD_BEEF;
const NEGATIVE_ZERO: u64 = 1 << 63;
const CANONICAL_NAN: u64 = 0x7FF8_0000_0000_0000;
const STRING_TAG: u16 = 0xFFFA;
const SYMBOL_TAG: u16 = 0xFFFB;
const BIGINT_TAG: u16 = 0xFFFD;
/// The word of the fake VM that the fake jump and comparison slow paths
/// count their calls in.
const VM_SLOW_JUMPS_WORD: usize = 8;

/// The `ArithFeedback` the instructions here run with: every kind of
/// operand, and int32 results that did not fit, so that no instruction
/// exits.
const GENERAL_FEEDBACK: u8 = 1 | 1 << 1 | 1 << 2 | 1 << 3;
/// Every kind of operand, with int32 results that always fit: int32
/// operations exit where theirs do not.
const INT32_RESULTS_FEEDBACK: u8 = 1 | 1 << 1 | 1 << 3;
/// What `run_instruction_with()` results in for code that exited.
const EXITED: u64 = (value::UNDEFINED_TAG as u64) << 48 | 0xE817;

#[jit_abi]
extern "C" fn marker_values(vm: *mut u64, pc: u32, dst: *mut u64, _lhs: u64, _rhs: u64) -> i64 {
    // SAFETY: Compiled code passes the address of a frame slot.
    unsafe { *dst = MARKER };
    continuation_after(vm, pc)
}

/// With records, `value` is the record, whose outputs get the marker.
#[jit_abi]
extern "C" fn marker_scalar(vm: *mut u64, pc: u32, instruction: *const u8, value: u64) -> SlowPathResult {
    // SAFETY: Compiled code passes a pointer to its instruction.
    if unsafe { slow_path_takes_record(instruction) } {
        let record = value as *mut u64;
        // SAFETY: As above, and the record is in the JIT frame.
        unsafe {
            let opcode = OpCode::from_u8(*instruction).expect("compiled code passes an instruction");
            for (index, field) in slow_path_layout(opcode).fields.iter().enumerate() {
                if field.role == OperandRole::Out {
                    *record.add(index) = MARKER;
                }
            }
        }
    }
    SlowPathResult {
        control: continuation_after(vm, pc),
        value: MARKER,
    }
}

/// A fake `libjs_jit_call` that writes `MARKER` into the destination of the
/// `Call`.
#[jit_abi]
extern "C" fn marker_call(vm: *mut u64, frame: *mut u64, pc: u32) -> i64 {
    let Instruction::Call { dst, .. } = decoded(vm, pc) else {
        panic!("not a Call");
    };
    // SAFETY: The frame is the fake frame of the running test.
    unsafe { *frame.add(FRAME_HEADER_WORDS + dst.raw() as usize) = MARKER };
    continuation_after(vm, pc)
}

/// Counts its calls, and writes `MARKER`.
#[jit_abi]
extern "C" fn marker_comparison(vm: *mut u64, pc: u32, dst: *mut u64, _lhs: u64, _rhs: u64) -> i64 {
    // SAFETY: The fake VM has a word for this, and compiled code passes the
    // address of a frame slot.
    unsafe {
        *vm.add(VM_SLOW_JUMPS_WORD) += 1;
        *dst = MARKER;
    };
    continuation_after(vm, pc)
}

thread_local! {
    static STRICT_EQUALITY_CALLS: Cell<u64> = const { Cell::new(0) };
}

/// Counts its calls, and finds any values strictly equal.
#[jit_abi]
extern "C" fn marker_strictly_equals(_lhs: u64, _rhs: u64) -> u64 {
    STRICT_EQUALITY_CALLS.set(STRICT_EQUALITY_CALLS.get() + 1);
    1
}

/// Counts its calls, and jumps to the true target.
#[jit_abi]
extern "C" fn marker_jump(vm: *mut u64, _pc: u32, _lhs: u64, _rhs: u64, if_true: u32, _if_false: u32) -> i64 {
    // SAFETY: The fake VM has a word for this.
    unsafe { *vm.add(VM_SLOW_JUMPS_WORD) += 1 };
    i64::from(if_true)
}

/// The word of the fake VM that the fake `PutByValue` slow path counts its
/// calls in.
const VM_SLOW_PUTS_WORD: usize = 9;

#[jit_abi]
extern "C" fn marker_put(
    vm: *mut u64,
    pc: u32,
    _instruction: *const u8,
    _base: u64,
    _property: u64,
    _src: u64,
) -> SlowPathResult {
    // SAFETY: The tests that put by value give the fake VM this word.
    unsafe { *vm.add(VM_SLOW_PUTS_WORD) += 1 };
    SlowPathResult {
        control: continuation_after(vm, pc),
        value: 0,
    }
}

/// Counts its calls like `marker_put`, and throws: the interpreter is to
/// take over.
#[jit_abi]
extern "C" fn marker_throw(
    vm: *mut u64,
    _pc: u32,
    _instruction: *const u8,
    _base: u64,
    _property: u64,
    _src: u64,
) -> SlowPathResult {
    // SAFETY: The tests that throw give the fake VM this word.
    unsafe { *vm.add(VM_SLOW_PUTS_WORD) += 1 };
    SlowPathResult { control: -1, value: 0 }
}

/// For binding accesses, which only reach their slow paths where a binding
/// is uninitialized: throws, and the interpreter is to take over.
#[jit_abi]
extern "C" fn throwing_binding_access(_vm: *mut u64, _pc: u32) -> SlowPathResult {
    SlowPathResult { control: -1, value: 0 }
}

/// For Increment and Decrement (one output) and their postfix forms (two).
#[jit_abi]
extern "C" fn marker_record(vm: *mut u64, pc: u32, instruction: *const u8, outputs: *mut u64, _input: u64) -> i64 {
    // SAFETY: `outputs` is the record in the JIT frame, with a word per field.
    unsafe {
        *outputs = MARKER;
        let opcode = *instruction;
        if opcode == OpCode::PostfixIncrement as u8 || opcode == OpCode::PostfixDecrement as u8 {
            *outputs.add(1) = MARKER;
        }
    }
    continuation_after(vm, pc)
}

static NO_PROPERTY_CACHES: [u64; 16] = [0; 16];

/// The class of fake plain objects, in their word 0 (see
/// `cell_block_mask`).
const PLAIN_OBJECT_CLASS: u64 = 0x7000;

/// Word 0 of fake Date objects, whose time value is word 2 (see `date_class`
/// and `date_value` in the test layout).
const DATE_CLASS: u64 = 0x7400;

fn layout() -> FrameLayout {
    FrameLayout {
        number_of_registers: 8,
        registers_and_locals_count: 10,
        number_of_constants: 2,
        number_of_arguments: 3,
    }
}

fn argument(index: u32) -> Operand {
    Operand::from_raw(layout().arguments_base() + index)
}

/// `r(5) = argument(0)[argument(1)]`
fn get_element_of_argument(cache: u32) -> Instruction<'static> {
    Instruction::GetByValue {
        keyed_feedback: 0,
        dst: r(5),
        base: argument(0),
        property: argument(1),
        cache,
    }
}

/// Gives `snapshot` the runtime of the tests, with slow paths that leave a marker.
fn set_marker_runtime(snapshot: &mut Snapshot) {
    use OpCode as O;
    let mut runtime = runtime();
    runtime.object_allocation.template = snapshot.add(&[PLAIN_OBJECT_CLASS]);
    let mut slow_paths = runtime.slow_paths.to_vec();
    let mut set = |opcode: OpCode, address: u64| slow_paths[opcode as usize] = fake_slow_path(address);
    for opcode in [
        O::Add,
        O::AddLhsInt32,
        O::AddRhsInt32,
        O::Sub,
        O::SubRhsInt32,
        O::Mul,
        O::MulRhsInt32,
        O::Div,
        O::DivRhsInt32,
        O::Mod,
        O::ModRhsInt32,
        O::BitwiseAnd,
        O::BitwiseAndRhsInt32,
        O::BitwiseOr,
        O::BitwiseOrRhsInt32,
        O::BitwiseXor,
        O::BitwiseXorRhsInt32,
        O::LeftShift,
        O::LeftShiftRhsInt32,
        O::RightShift,
        O::RightShiftRhsInt32,
        O::UnsignedRightShift,
        O::UnsignedRightShiftRhsInt32,
    ] {
        set(opcode, marker_values as *const () as u64);
    }
    for opcode in [
        O::LessThan,
        O::LessThanRhsInt32,
        O::LessThanEquals,
        O::LessThanEqualsRhsInt32,
        O::GreaterThan,
        O::GreaterThanRhsInt32,
        O::GreaterThanEquals,
        O::GreaterThanEqualsRhsInt32,
        O::LooselyEquals,
        O::LooselyEqualsRhsInt32,
        O::LooselyInequals,
        O::LooselyInequalsRhsInt32,
    ] {
        set(opcode, marker_comparison as *const () as u64);
    }
    for opcode in 0..crate::bytecode::NUM_OPCODES {
        let opcode = OpCode::from_u8(u8::try_from(opcode).unwrap()).unwrap();
        let name = opcode.name();
        if name.starts_with("Jump") && slow_path_call(opcode) == Some(SlowPathCall::JumpValues) {
            set(opcode, marker_jump as *const () as u64);
        }
    }
    for opcode in [
        O::UnaryPlus,
        O::UnaryMinus,
        O::BitwiseNot,
        O::ToInt32,
        O::ToObject,
        O::ToLength,
        O::ToPrimitiveWithStringHint,
    ] {
        set(opcode, marker_scalar as *const () as u64);
    }
    for opcode in [O::GetByValue, O::GetLength, O::GetGlobal, O::GetById, O::In] {
        set(opcode, marker_scalar as *const () as u64);
    }
    for opcode in [O::PutByValue, O::SetGlobal, O::PutById] {
        set(opcode, marker_put as *const () as u64);
    }
    for opcode in [O::GetBinding, O::SetLexicalBinding] {
        set(opcode, throwing_binding_access as *const () as u64);
    }
    runtime.jit_call = marker_call as *const () as u64;
    runtime.strictly_equals = marker_strictly_equals as *const () as u64;
    runtime.float64_functions = crate::snapshot::Float64FunctionAddresses(fake_float64_function);
    for opcode in [O::ObjectPropertyIteratorNext, O::ResolveThisBinding] {
        set(opcode, marker_put as *const () as u64);
    }
    for opcode in [O::ThrowIfTDZ, O::ThrowIfNotObject, O::ThrowIfNullish] {
        set(opcode, marker_throw as *const () as u64);
    }
    runtime.layout = fake_object_layout();
    // Fake objects have the capacity of their inline storage at byte 40,
    // their shape at word 6, their named properties at word 7 and inline
    // storage from word 8 on; shapes their dictionary generation at byte 84.
    runtime.offsets.object_class_bits = 15;
    runtime.offsets.object_shape = 48;
    runtime.offsets.object_named_properties = 56;
    runtime.object_allocation.inline_storage_offset = 64;
    runtime.object_allocation.plain_inline_storage_offset = 64;
    runtime.object_allocation.inline_capacity_offset = 40;
    runtime.offsets.shape_dictionary_generation = 84;
    runtime.dynamic_calls.object_flag_is_ecmascript_function = FLAG_IS_ECMASCRIPT_FUNCTION;
    for opcode in [O::Increment, O::Decrement, O::PostfixIncrement, O::PostfixDecrement] {
        set(opcode, marker_record as *const () as u64);
    }
    runtime.slow_paths = slow_paths.leak();
    snapshot.runtime = runtime;
}

/// Compiles `program` with the marker slow paths and runs it with `arguments`.
fn run_program(program: &Program, arguments: &[u64], prepare: impl FnOnce(&mut Machine)) -> (JitResult, Machine) {
    run_program_with_snapshot(program, arguments, |_| {}, prepare)
}

/// Like `run_program()`, with `prepare_snapshot` changing the snapshot first.
fn run_program_with_snapshot(
    program: &Program,
    arguments: &[u64],
    prepare_snapshot: impl FnOnce(&mut Snapshot),
    prepare: impl FnOnce(&mut Machine),
) -> (JitResult, Machine) {
    let (snapshot, compiled) = compile_program(program, prepare_snapshot);
    run_compiled_program(&snapshot, &compiled, arguments, prepare)
}

fn compile_program(program: &Program, prepare_snapshot: impl FnOnce(&mut Snapshot)) -> (Snapshot, CompiledCode) {
    let mut snapshot = crate::builder::tests::snapshot_for(program, layout());
    set_marker_runtime(&mut snapshot);
    snapshot.executables[0].feedback.arith = snapshot.add(&[GENERAL_FEEDBACK]);
    snapshot.executables[0].property_caches_address = NO_PROPERTY_CACHES.as_ptr() as u64;
    prepare_snapshot(&mut snapshot);
    let compiled = compile_for::<crate::asm::MacroAssembler>(&snapshot, &|_| true, &mut crate::scratch::Scratch::new())
        .unwrap_or_else(|failure| panic!("compilation failed: {failure:?}"));
    (snapshot, compiled)
}

fn run_compiled_program(
    snapshot: &Snapshot,
    compiled: &CompiledCode,
    arguments: &[u64],
    prepare: impl FnOnce(&mut Machine),
) -> (JitResult, Machine) {
    let mut machine = Machine::new(layout(), arguments);
    // Room for the words the fakes here use.
    machine.vm.resize(12, 0);
    machine.executable.resize(4, 0);
    machine.frame[4] = machine.executable.as_ptr() as u64;
    prepare(&mut machine);
    STRICT_EQUALITY_CALLS.set(0);
    let result = machine.run(snapshot, compiled);
    machine.vm[VM_SLOW_JUMPS_WORD] += STRICT_EQUALITY_CALLS.get();
    (result, machine)
}

/// Runs `instruction`, which writes `r(5)` from the arguments, and returns `r(5)`.
fn run_instruction(instruction: Instruction<'static>, arguments: &[u64]) -> u64 {
    run_instruction_with(GENERAL_FEEDBACK, instruction, arguments).0
}

/// Like `run_instruction()`, with arithmetic feedback `feedback`, and
/// `EXITED` if the code exits. Also returns the number of calls of the
/// fake comparison and jump slow paths.
fn run_instruction_with(feedback: u8, instruction: Instruction<'static>, arguments: &[u64]) -> (u64, u64) {
    compile_instruction(feedback, instruction)(arguments)
}

fn compile_instruction(feedback: u8, instruction: Instruction<'static>) -> impl Fn(&[u64]) -> (u64, u64) {
    let program = assemble_returning_r5(instruction.clone());
    let (snapshot, compiled) = compile_program(&program, |snapshot| {
        snapshot.executables[0].feedback.arith = snapshot.add(&[feedback]);
    });
    move |arguments| instruction_result(run_compiled_program(&snapshot, &compiled, arguments, |_| {}))
}

fn instruction_result((result, machine): (JitResult, Machine)) -> (u64, u64) {
    let slow_calls = machine.vm[VM_SLOW_JUMPS_WORD];
    if result.status == crate::code::JitStatus::Resume as u64 {
        return (EXITED, slow_calls);
    }
    assert_eq!(result.status, RETURNED);
    (result.value, slow_calls)
}

fn double(number: f64) -> u64 {
    number.to_bits()
}

/// Operand values covering every case the fast paths distinguish.
fn values() -> Vec<u64> {
    let mut values = [
        0,
        1,
        -1,
        2,
        -7,
        7,
        31,
        32,
        33,
        1 << 20,
        i32::MAX,
        i32::MIN,
        i32::MAX - 1,
        i32::MIN + 1,
    ]
    .into_iter()
    .map(value::int32)
    .collect::<Vec<_>>();
    values.extend(
        [
            0.5,
            -2.5,
            3.0,
            -0.0,
            1e10,
            -1e10,
            2_147_483_648.0,
            -2_147_483_649.0,
            4_294_967_297.0,
            9_007_199_254_740_991.0,
            1e300,
            9.3e18,
            -9_223_372_036_854_775_808.0,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::MIN_POSITIVE,
        ]
        .into_iter()
        .map(double),
    );
    values.extend([
        CANONICAL_NAN,
        value::TRUE,
        value::FALSE,
        value::UNDEFINED,
        value::NULL,
        value::EMPTY,
        object_value(&PLAIN_OBJECTS[0]),
        object_value(&PLAIN_OBJECTS[1]),
        object_value(&HTMLDDA_OBJECT),
        fake_string(false),
        fake_string(false),
        fake_string(true),
        fake_string(true),
        u64::from(SYMBOL_TAG) << 48 | 0x1000,
        u64::from(BIGINT_TAG) << 48 | 0x1000,
    ]);
    values
}

/// The offset of `PrimitiveString::m_is_interned` in the fake strings, see
/// `primitive_string_is_interned` in the test layout.
const FAKE_STRING_IS_INTERNED_OFFSET: usize = 9;

/// A string value pointing at fake (leaked) string memory.
fn fake_string(interned: bool) -> u64 {
    let memory: &'static mut [u8; 32] = Box::leak(Box::new([0u8; 32]));
    memory[FAKE_STRING_IS_INTERNED_OFFSET] = u8::from(interned);
    u64::from(STRING_TAG) << 48 | memory.as_ptr() as u64
}

fn fake_string_is_interned(bits: u64) -> bool {
    let pointer = (bits & ((1 << 48) - 1)) as *const u8;
    // SAFETY: Only called on values made by fake_string(), whose memory is leaked.
    unsafe { *pointer.add(FAKE_STRING_IS_INTERNED_OFFSET) != 0 }
}

/// Fake objects whose flags (at byte 8) fast paths may read.
static PLAIN_OBJECTS: [[u64; 4]; 2] = [[0; 4]; 2];
static HTMLDDA_OBJECT: [u64; 4] = [0, HTMLDDA_FLAG as u64, 0, 0];

/// The number of an int32 or a double (NaN too), which the instructions
/// built as IR handle inline.
fn number(bits: u64) -> Option<f64> {
    if is_int32(bits) {
        Some(f64::from(int(bits)))
    } else if bits == CANONICAL_NAN || (bits >> 48) & 0x7FF8 != 0x7FF8 {
        Some(f64::from_bits(bits))
    } else {
        None
    }
}

/// ToInt32 for the operands handled inline.
fn to_int32(bits: u64) -> Option<i32> {
    match bits {
        value::TRUE => return Some(1),
        value::FALSE | value::UNDEFINED | value::NULL | value::EMPTY => return Some(0),
        _ => {}
    }
    let number = number(bits)?;
    if !number.is_finite() {
        return Some(0);
    }
    Some((number.trunc().rem_euclid(4_294_967_296.0) as u64 as u32).cast_signed())
}

/// The result of `op` with arithmetic `feedback`: `MARKER` for the slow
/// path, `EXITED` where the code exits.
fn binary(op: BinaryOp, lhs: u64, rhs: u64, feedback: u8) -> u64 {
    let int32_results = feedback == INT32_RESULTS_FEEDBACK;
    let both_int32 = is_int32(lhs) && is_int32(rhs);
    let (l, r) = (int(lhs), int(rhs));
    match op {
        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div => {
            if int32_results && both_int32 && op != BinaryOp::Div {
                let exact = match op {
                    BinaryOp::Add => l.checked_add(r),
                    BinaryOp::Sub => l.checked_sub(r),
                    _ => l.checked_mul(r).filter(|product| *product != 0 || (l | r) >= 0),
                };
                return exact.map_or(EXITED, value::int32);
            }
            match (number(lhs), number(rhs)) {
                (Some(l), Some(r)) => box_number(double_operation(op, l, r)),
                _ => MARKER,
            }
        }
        BinaryOp::Mod => {
            if !int32_results || !both_int32 {
                // NB: Numbers take the fast path where they are positive integers below 2^53.
                let fits = |value: &f64| *value > 0.0 && *value < 2f64.powi(53) && value.fract() == 0.0;
                return match (number(lhs).filter(fits), number(rhs).filter(fits)) {
                    (Some(l), Some(r)) => box_number(l % r),
                    _ => MARKER,
                };
            }
            if r == 0 {
                return EXITED;
            }
            let remainder = i64::from(l) % i64::from(r);
            if remainder == 0 && l < 0 {
                EXITED
            } else {
                value::int32(remainder as i32)
            }
        }
        _ => {
            let (Some(l), Some(r)) = (to_int32(lhs), to_int32(rhs)) else {
                return MARKER;
            };
            let count = r.cast_unsigned() & 31;
            match op {
                BinaryOp::BitwiseAnd => value::int32(l & r),
                BinaryOp::BitwiseOr => value::int32(l | r),
                BinaryOp::BitwiseXor => value::int32(l ^ r),
                BinaryOp::LeftShift => value::int32(l.wrapping_shl(count)),
                BinaryOp::RightShift => value::int32(l >> count),
                _ => {
                    let result = l.cast_unsigned() >> count;
                    match i32::try_from(result) {
                        Ok(result) => value::int32(result),
                        Err(_) if int32_results => EXITED,
                        Err(_) => f64::from(result).to_bits(),
                    }
                }
            }
        }
    }
}

fn double_operation(op: BinaryOp, lhs: f64, rhs: f64) -> f64 {
    match op {
        BinaryOp::Add => lhs + rhs,
        BinaryOp::Sub => lhs - rhs,
        BinaryOp::Mul => lhs * rhs,
        BinaryOp::Div => lhs / rhs,
        _ => unreachable!(),
    }
}

fn binary_instruction(op: BinaryOp, lhs: OperationInput, rhs: OperationInput) -> Instruction<'static> {
    use OperationInput::Int32;
    use OperationInput::Operand as Slot;
    let dst = r(5);
    macro_rules! pick {
        ($slots:ident, $rhs_int32:ident) => {
            match (lhs, rhs) {
                (Slot(lhs), Slot(rhs)) => Instruction::$slots {
                    arith_feedback: 0,
                    dst,
                    lhs,
                    rhs,
                },
                (Slot(lhs), Int32(rhs)) => Instruction::$rhs_int32 {
                    arith_feedback: 0,
                    dst,
                    lhs,
                    rhs,
                },
                _ => unreachable!(),
            }
        };
    }
    match op {
        BinaryOp::Add => match (lhs, rhs) {
            (Int32(lhs), Slot(rhs)) => Instruction::AddLhsInt32 {
                arith_feedback: 0,
                dst,
                lhs,
                rhs,
            },
            _ => pick!(Add, AddRhsInt32),
        },
        BinaryOp::Sub => pick!(Sub, SubRhsInt32),
        BinaryOp::Mul => pick!(Mul, MulRhsInt32),
        BinaryOp::Div => pick!(Div, DivRhsInt32),
        BinaryOp::Mod => pick!(Mod, ModRhsInt32),
        BinaryOp::BitwiseAnd => pick!(BitwiseAnd, BitwiseAndRhsInt32),
        BinaryOp::BitwiseOr => pick!(BitwiseOr, BitwiseOrRhsInt32),
        BinaryOp::BitwiseXor => pick!(BitwiseXor, BitwiseXorRhsInt32),
        BinaryOp::LeftShift => pick!(LeftShift, LeftShiftRhsInt32),
        BinaryOp::RightShift => pick!(RightShift, RightShiftRhsInt32),
        BinaryOp::UnsignedRightShift => pick!(UnsignedRightShift, UnsignedRightShiftRhsInt32),
    }
}

const BINARY_OPS: [BinaryOp; 11] = [
    BinaryOp::Add,
    BinaryOp::Sub,
    BinaryOp::Mul,
    BinaryOp::Div,
    BinaryOp::Mod,
    BinaryOp::BitwiseAnd,
    BinaryOp::BitwiseOr,
    BinaryOp::BitwiseXor,
    BinaryOp::LeftShift,
    BinaryOp::RightShift,
    BinaryOp::UnsignedRightShift,
];

#[test]
fn binary_operations_on_two_operands() {
    let values = values();
    for feedback in [GENERAL_FEEDBACK, INT32_RESULTS_FEEDBACK] {
        for op in BINARY_OPS {
            let instruction = binary_instruction(
                op,
                OperationInput::Operand(argument(0)),
                OperationInput::Operand(argument(1)),
            );
            let run = compile_instruction(feedback, instruction);
            for lhs in &values {
                for rhs in &values {
                    let (result, _) = run(&[*lhs, *rhs]);
                    assert_eq!(
                        result,
                        binary(op, *lhs, *rhs, feedback),
                        "{op:?} {lhs:#x} {rhs:#x} with feedback {feedback:#x}: got {result:#x}"
                    );
                }
            }
        }
    }
}

#[test]
fn double_operations_on_values_that_die_at_them() {
    // ((a0 * a1 - a1) / a0, then a1 minus that): each product, difference and quotient dies at the next operation,
    // as its left operand or (last) its right one, whose output then takes its register.
    let program = assemble_without_labels(vec![
        Instruction::Enter,
        Instruction::Mul {
            arith_feedback: 0,
            dst: r(5),
            lhs: argument(0),
            rhs: argument(1),
        },
        Instruction::Sub {
            arith_feedback: 1,
            dst: r(6),
            lhs: r(5),
            rhs: argument(1),
        },
        Instruction::Div {
            arith_feedback: 2,
            dst: r(7),
            lhs: r(6),
            rhs: argument(0),
        },
        Instruction::Sub {
            arith_feedback: 3,
            dst: r(5),
            lhs: argument(1),
            rhs: r(7),
        },
        Instruction::Return { value: r(5) },
    ]);
    let (snapshot, compiled) = compile_program(&program, |snapshot| {
        snapshot.executables[0].feedback.arith = snapshot.add(&[crate::snapshot::arith_feedback::DOUBLE; 4]);
    });
    let numbers = [0.5, -1.25, 3.0, 1e300, -0.0, f64::INFINITY, f64::NAN, 7.75];
    for lhs in numbers {
        for rhs in numbers {
            let (result, _) = instruction_result(run_compiled_program(
                &snapshot,
                &compiled,
                &[double(lhs), double(rhs)],
                |_| {},
            ));
            let expected = box_number(rhs - (lhs * rhs - rhs) / lhs);
            assert_eq!(result, expected, "{lhs:?} {rhs:?}: got {result:#x}");
        }
    }
}

#[test]
fn binary_operations_with_an_int32_operand() {
    let values = values();
    for feedback in [GENERAL_FEEDBACK, INT32_RESULTS_FEEDBACK] {
        for op in BINARY_OPS {
            for immediate in [0, 1, -1, 5, 31, 33, i32::MAX, i32::MIN] {
                let instruction = binary_instruction(
                    op,
                    OperationInput::Operand(argument(0)),
                    OperationInput::Int32(immediate),
                );
                let run = compile_instruction(feedback, instruction);
                for lhs in &values {
                    let (result, _) = run(&[*lhs, value::UNDEFINED]);
                    let expected = binary(op, *lhs, value::int32(immediate), feedback);
                    assert_eq!(result, expected, "{op:?} {lhs:#x} {immediate}: got {result:#x}");
                }
                if op == BinaryOp::Add {
                    let instruction = binary_instruction(
                        op,
                        OperationInput::Int32(immediate),
                        OperationInput::Operand(argument(0)),
                    );
                    let run = compile_instruction(feedback, instruction);
                    for rhs in &values {
                        let (result, _) = run(&[*rhs, value::UNDEFINED]);
                        let expected = binary(op, value::int32(immediate), *rhs, feedback);
                        assert_eq!(result, expected, "{immediate} + {rhs:#x}: got {result:#x}");
                    }
                }
            }
        }
    }
}

#[test]
fn unary_operations() {
    for (feedback, value) in [GENERAL_FEEDBACK, INT32_RESULTS_FEEDBACK]
        .into_iter()
        .flat_map(|feedback| values().into_iter().map(move |value| (feedback, value)))
    {
        let plus = if number(value).is_some() { value } else { MARKER };
        let minus = match number(value) {
            _ if feedback == INT32_RESULTS_FEEDBACK && is_int32(value) && matches!(int(value), 0 | i32::MIN) => EXITED,
            Some(number) => box_number(-number),
            None => MARKER,
        };
        let not = to_int32(value).map_or(MARKER, |integer| value::int32(!integer));
        let to_int32 = to_int32(value).map_or(MARKER, value::int32);
        let to_object = if (value >> 48) as u16 == value::OBJECT_TAG {
            value
        } else {
            MARKER
        };
        let to_length = if is_int32(value) && int(value) >= 0 {
            value
        } else {
            MARKER
        };
        let to_primitive = if (value >> 48) as u16 == value::OBJECT_TAG {
            MARKER
        } else if value == value::EMPTY {
            value::UNDEFINED
        } else {
            value
        };
        let (dst, src) = (r(5), argument(0));
        for (instruction, expected) in [
            (
                Instruction::UnaryPlus {
                    arith_feedback: 0,
                    dst,
                    src,
                },
                plus,
            ),
            (
                Instruction::UnaryMinus {
                    arith_feedback: 0,
                    dst,
                    src,
                },
                minus,
            ),
            (
                Instruction::BitwiseNot {
                    arith_feedback: 0,
                    dst,
                    src,
                },
                not,
            ),
            (
                Instruction::ToInt32 {
                    arith_feedback: 0,
                    dst,
                    value: src,
                },
                to_int32,
            ),
            (Instruction::ToObject { dst, value: src }, to_object),
            (Instruction::ToLength { dst, value: src }, to_length),
            (Instruction::ToPrimitiveWithStringHint { dst, value: src }, to_primitive),
        ] {
            let (result, _) = run_instruction_with(feedback, instruction.clone(), &[value, value::UNDEFINED]);
            assert_eq!(
                result, expected,
                "{instruction:?} of {value:#x} with feedback {feedback:#x}: got {result:#x}"
            );
        }
    }
}

fn updated(value: u64, delta: i32, feedback: u8) -> u64 {
    if feedback == INT32_RESULTS_FEEDBACK && is_int32(value) {
        return int(value).checked_add(delta).map_or(EXITED, value::int32);
    }
    number(value).map_or(MARKER, |number| box_number(number + f64::from(delta)))
}

#[test]
fn updates() {
    for (feedback, value) in [GENERAL_FEEDBACK, INT32_RESULTS_FEEDBACK]
        .into_iter()
        .flat_map(|feedback| values().into_iter().map(move |value| (feedback, value)))
    {
        let run = |program: &Program| {
            let (result, _) = run_program_with_snapshot(
                program,
                &[value, value::UNDEFINED],
                |snapshot| snapshot.executables[0].feedback.arith = snapshot.add(&[feedback]),
                |_| {},
            );
            if result.status == crate::code::JitStatus::Resume as u64 {
                return EXITED;
            }
            assert_eq!(result.status, RETURNED);
            result.value
        };
        for (delta, increment) in [(1, true), (-1, false)] {
            let expected = updated(value, delta, feedback);
            let instruction = if increment {
                Instruction::Increment {
                    arith_feedback: 0,
                    dst: r(5),
                }
            } else {
                Instruction::Decrement {
                    arith_feedback: 0,
                    dst: r(5),
                }
            };
            let program = assemble_without_labels(vec![
                Instruction::Enter,
                Instruction::Mov {
                    dst: r(5),
                    src: argument(0),
                },
                instruction.clone(),
                Instruction::Return { value: r(5) },
            ]);
            let result = run(&program);
            assert_eq!(result, expected, "{delta:+} of {value:#x} with feedback {feedback:#x}");

            // Postfix: r6 gets the old value, r5 the new one.
            let instruction = if increment {
                Instruction::PostfixIncrement {
                    arith_feedback: 0,
                    dst: r(6),
                    src: r(5),
                }
            } else {
                Instruction::PostfixDecrement {
                    arith_feedback: 0,
                    dst: r(6),
                    src: r(5),
                }
            };
            let postfix = |returned: Operand| {
                assemble_without_labels(vec![
                    Instruction::Enter,
                    Instruction::Mov {
                        dst: r(5),
                        src: argument(0),
                    },
                    instruction.clone(),
                    Instruction::Return { value: returned },
                ])
            };
            let result = run(&postfix(r(5)));
            assert_eq!(
                result, expected,
                "postfix {delta:+} of {value:#x} with feedback {feedback:#x}"
            );
            // NB: Where nothing reads the new value, int32 arithmetic does not
            //     exit for overflowing it.
            let old_value = match expected {
                MARKER => expected,
                EXITED if value::as_int32(value).is_none() => expected,
                _ => value,
            };
            let result = run(&postfix(r(6)));
            assert_eq!(result, old_value, "old value of postfix {delta:+} of {value:#x}");
        }
    }
}

#[test]
fn slow_paths_preserve_registers() {
    // r6 and r7 live across the Add in registers, and keep them when the Add
    // takes its slow path.
    let program = assemble_without_labels(vec![
        Instruction::Enter,
        Instruction::Mov {
            dst: r(6),
            src: argument(1),
        },
        Instruction::AddRhsInt32 {
            arith_feedback: 0,
            dst: r(7),
            lhs: argument(1),
            rhs: 1,
        },
        add(r(5), argument(0), r(6)),
        Instruction::NewArray {
            dst: l(0),
            element_count: 3,
            elements: crate::test_zone().alloc_slice_copy(&[r(5), r(6), r(7)]),
        },
        Instruction::Return { value: l(0) },
    ]);
    let add_pc = program.offsets[3];
    // The fast path: 2 + 40 + 40 + 41.
    let (result, _) = run_program(&program, &[value::int32(2), value::int32(40)], |_| {});
    assert_eq!(result, returned(value::int32(123)));
    // The slow path: MARKER (as an int32, 0xDEADBEEF) + 40 + 41.
    let (result, _) = run_program(&program, &[value::UNDEFINED, value::int32(40)], |_| {});
    assert_eq!(result, returned(value::int32(int(MARKER).wrapping_add(81))));
    // An exception that leaves the interpreter needs no more of the frame
    // than where it was thrown.
    let (result, machine) = run_program(&program, &[value::UNDEFINED, value::int32(40)], |machine| {
        machine.state.borrow_mut().fail = Some((add_pc, -1));
    });
    assert_eq!(result.status, EXIT_INTERPRETER);
    assert_eq!(machine.program_counter(), add_pc);
    assert_ne!(machine.slot(r(7)), value::int32(41));
}

fn tag(bits: u64) -> u16 {
    (bits >> 48) as u16
}

/// Strict and loose equality of the kinds of values the instructions built
/// as IR handle inline, or `None` for the slow path: numbers, and strings
/// with the same bits or that are both interned. A strict equality with an
/// int32 immediate is false for anything but numbers.
fn equality(lhs: u64, rhs: u64, loose: bool, rhs_is_immediate: bool) -> Option<bool> {
    if let (Some(lhs), Some(rhs)) = (number(lhs), number(rhs)) {
        return Some(lhs == rhs);
    }
    if rhs_is_immediate {
        return if loose { None } else { Some(false) };
    }
    if tag(lhs) == STRING_TAG && tag(rhs) == STRING_TAG {
        if lhs == rhs {
            return Some(true);
        }
        // Two different interned strings never have the same contents.
        if fake_string_is_interned(lhs) && fake_string_is_interned(rhs) {
            return Some(false);
        }
    }
    None
}

/// The result of a comparison's inline paths, or `None` for the slow path.
fn comparison(comparison: Comparison, lhs: u64, rhs: u64, rhs_is_immediate: bool) -> Option<bool> {
    let relation = |lhs: f64, rhs: f64| match comparison {
        Comparison::LessThan => lhs < rhs,
        Comparison::LessThanEquals => lhs <= rhs,
        Comparison::GreaterThan => lhs > rhs,
        _ => lhs >= rhs,
    };
    let equal = |loose| equality(lhs, rhs, loose, rhs_is_immediate);
    match comparison {
        Comparison::StrictlyEquals => equal(false),
        Comparison::StrictlyInequals => equal(false).map(|equal| !equal),
        Comparison::LooselyEquals => equal(true),
        Comparison::LooselyInequals => equal(true).map(|equal| !equal),
        _ if tag(lhs) == STRING_TAG && tag(rhs) == STRING_TAG => {
            // The fake string order compares their addresses. Both tags are the same.
            Some(comparison.compare_int32(lhs.cmp(&rhs) as i32, 0))
        }
        _ => Some(relation(number(lhs)?, number(rhs)?)),
    }
}

const COMPARISONS: [Comparison; 8] = [
    Comparison::LessThan,
    Comparison::LessThanEquals,
    Comparison::GreaterThan,
    Comparison::GreaterThanEquals,
    Comparison::StrictlyEquals,
    Comparison::StrictlyInequals,
    Comparison::LooselyEquals,
    Comparison::LooselyInequals,
];

fn compare_instruction(
    comparison: Comparison,
    dst: Operand,
    lhs: Operand,
    rhs: OperationInput,
) -> Instruction<'static> {
    use OperationInput::Int32;
    use OperationInput::Operand as Slot;
    macro_rules! pick {
        ($slots:ident, $rhs_int32:ident) => {
            match rhs {
                Slot(rhs) => Instruction::$slots {
                    arith_feedback: 0,
                    dst,
                    lhs,
                    rhs,
                },
                Int32(rhs) => Instruction::$rhs_int32 {
                    arith_feedback: 0,
                    dst,
                    lhs,
                    rhs,
                },
            }
        };
    }
    match comparison {
        Comparison::LessThan => pick!(LessThan, LessThanRhsInt32),
        Comparison::LessThanEquals => pick!(LessThanEquals, LessThanEqualsRhsInt32),
        Comparison::GreaterThan => pick!(GreaterThan, GreaterThanRhsInt32),
        Comparison::GreaterThanEquals => pick!(GreaterThanEquals, GreaterThanEqualsRhsInt32),
        Comparison::StrictlyEquals => pick!(StrictlyEquals, StrictlyEqualsRhsInt32),
        Comparison::StrictlyInequals => pick!(StrictlyInequals, StrictlyInequalsRhsInt32),
        Comparison::LooselyEquals => pick!(LooselyEquals, LooselyEqualsRhsInt32),
        Comparison::LooselyInequals => pick!(LooselyInequals, LooselyInequalsRhsInt32),
        Comparison::Below | Comparison::BelowOrEqual | Comparison::Above | Comparison::AboveOrEqual => {
            unreachable!("JavaScript has no unsigned comparisons")
        }
    }
}

/// The conditional jump of `comparison`, in its plain or loop form.
fn compare_jump_instruction(
    comparison: Comparison,
    lhs: Operand,
    rhs: OperationInput,
    is_loop: bool,
    true_target: crate::bytecode::Label,
    false_target: crate::bytecode::Label,
) -> Instruction<'static> {
    use OperationInput::Int32;
    use OperationInput::Operand as Slot;
    macro_rules! pick {
        ($slots:ident, $loop_slots:ident, $int32:ident, $loop_int32:ident) => {
            match (rhs, is_loop) {
                (Slot(rhs), false) => Instruction::$slots {
                    arith_feedback: 0,
                    lhs,
                    rhs,
                    true_target,
                    false_target,
                },
                (Slot(rhs), true) => Instruction::$loop_slots {
                    arith_feedback: 0,
                    lhs,
                    rhs,
                    true_target,
                    false_target,
                },
                (Int32(rhs), false) => Instruction::$int32 {
                    arith_feedback: 0,
                    lhs,
                    rhs,
                    true_target,
                    false_target,
                },
                (Int32(rhs), true) => Instruction::$loop_int32 {
                    arith_feedback: 0,
                    lhs,
                    rhs,
                    true_target,
                    false_target,
                },
            }
        };
    }
    match comparison {
        Comparison::LessThan => pick!(
            JumpLessThan,
            JumpLessThanLoop,
            JumpLessThanRhsInt32,
            JumpLessThanLoopRhsInt32
        ),
        Comparison::LessThanEquals => pick!(
            JumpLessThanEquals,
            JumpLessThanEqualsLoop,
            JumpLessThanEqualsRhsInt32,
            JumpLessThanEqualsLoopRhsInt32
        ),
        Comparison::GreaterThan => pick!(
            JumpGreaterThan,
            JumpGreaterThanLoop,
            JumpGreaterThanRhsInt32,
            JumpGreaterThanLoopRhsInt32
        ),
        Comparison::GreaterThanEquals => pick!(
            JumpGreaterThanEquals,
            JumpGreaterThanEqualsLoop,
            JumpGreaterThanEqualsRhsInt32,
            JumpGreaterThanEqualsLoopRhsInt32
        ),
        Comparison::StrictlyEquals => pick!(
            JumpStrictlyEquals,
            JumpStrictlyEqualsLoop,
            JumpStrictlyEqualsRhsInt32,
            JumpStrictlyEqualsLoopRhsInt32
        ),
        Comparison::StrictlyInequals => {
            compare_jump_instruction(Comparison::StrictlyEquals, lhs, rhs, is_loop, false_target, true_target)
        }
        Comparison::LooselyEquals => pick!(
            JumpLooselyEquals,
            JumpLooselyEqualsLoop,
            JumpLooselyEqualsRhsInt32,
            JumpLooselyEqualsLoopRhsInt32
        ),
        Comparison::LooselyInequals => {
            compare_jump_instruction(Comparison::LooselyEquals, lhs, rhs, is_loop, false_target, true_target)
        }
        Comparison::Below | Comparison::BelowOrEqual | Comparison::Above | Comparison::AboveOrEqual => {
            unreachable!("JavaScript has no unsigned comparisons")
        }
    }
}

/// Whether the out-of-line path of `comparison` is the strict equality helper.
fn calls_strict_equality(comparison: Comparison, lhs: u64, rhs: u64) -> bool {
    match comparison {
        Comparison::StrictlyEquals | Comparison::StrictlyInequals => true,
        Comparison::LooselyEquals | Comparison::LooselyInequals => tag(lhs) == STRING_TAG && tag(rhs) == STRING_TAG,
        _ => false,
    }
}

/// What a comparison results in: its boolean, or for the slow path, what it
/// makes of the `MARKER` the fake writes, which is no `true`.
fn boolean(result: Option<bool>) -> u64 {
    match result {
        Some(true) => value::TRUE,
        Some(false) | None => value::FALSE,
    }
}

#[test]
fn comparisons() {
    let values = values();
    let check = |(result, slow_calls),
                 instruction: &Instruction<'static>,
                 lhs: u64,
                 rhs: u64,
                 expected: Option<bool>,
                 comparison: Comparison| {
        let context = format!("{instruction:?} {lhs:#x} {rhs:#x}: got {result:#x}");
        let found_equal = calls_strict_equality(comparison, lhs, rhs)
            && matches!(comparison, Comparison::StrictlyEquals | Comparison::LooselyEquals);
        assert_eq!(result, boolean(expected.or(Some(found_equal))), "{context}");
        assert_eq!(slow_calls, u64::from(expected.is_none()), "{context}");
    };
    for comparison in COMPARISONS {
        let instruction = compare_instruction(comparison, r(5), argument(0), OperationInput::Operand(argument(1)));
        let run = compile_instruction(GENERAL_FEEDBACK, instruction.clone());
        for lhs in &values {
            for rhs in &values {
                check(
                    run(&[*lhs, *rhs]),
                    &instruction,
                    *lhs,
                    *rhs,
                    self::comparison(comparison, *lhs, *rhs, false),
                    comparison,
                );
            }
        }
        for immediate in [0, 1, -1, 7, i32::MAX, i32::MIN] {
            let instruction = compare_instruction(comparison, r(5), argument(0), OperationInput::Int32(immediate));
            let run = compile_instruction(GENERAL_FEEDBACK, instruction.clone());
            for lhs in &values {
                let expected = self::comparison(comparison, *lhs, value::int32(immediate), true);
                let actual = run(&[*lhs, value::UNDEFINED]);
                check(actual, &instruction, *lhs, value::UNDEFINED, expected, comparison);
            }
        }
    }
}

#[test]
fn conditional_jumps() {
    let values = values();
    let rhs_choices = [
        OperationInput::Operand(argument(1)),
        OperationInput::Int32(7),
        OperationInput::Int32(-1),
    ];
    for comparison in COMPARISONS {
        for rhs in rhs_choices {
            for is_loop in [false, true] {
                let program = assemble(|label| {
                    vec![
                        Instruction::Enter,
                        compare_jump_instruction(comparison, argument(0), rhs, is_loop, label(2), label(3)),
                        Instruction::Return { value: c(1) },
                        Instruction::Return { value: c(0) },
                    ]
                });
                let constants = crate::builder::tests::test_constants();
                let (true_value, false_value) = (constants[1], constants[0]);
                let (snapshot, compiled) = compile_program(&program, |_| {});
                for lhs in &values {
                    for rhs_value in &values {
                        let (rhs_bits, rhs_is_immediate) = match rhs {
                            OperationInput::Operand(_) => (*rhs_value, false),
                            OperationInput::Int32(integer) => (value::int32(integer), true),
                        };
                        let (result, machine) = run_compiled_program(&snapshot, &compiled, &[*lhs, *rhs_value], |_| {});
                        let expected = self::comparison(comparison, *lhs, rhs_bits, rhs_is_immediate);
                        let context = format!("{comparison:?} {lhs:#x} {rhs_bits:#x} loop {is_loop}");
                        let slow_jumps = machine.vm[VM_SLOW_JUMPS_WORD];
                        match expected {
                            Some(taken) => {
                                assert_eq!(slow_jumps, 0, "{context}");
                                let value = if taken { true_value } else { false_value };
                                assert_eq!(result, returned(value), "{context}");
                            }
                            None => {
                                assert_eq!(slow_jumps, 1, "{context}");
                                // NB: The fake jumps to true_target, the false branch of != and !==.
                                let is_inequality =
                                    matches!(comparison, Comparison::StrictlyInequals | Comparison::LooselyInequals);
                                let value = if is_inequality { false_value } else { true_value };
                                assert_eq!(result, returned(value), "{context}");
                            }
                        }
                        if matches!(rhs, OperationInput::Int32(_)) {
                            break;
                        }
                    }
                }
            }
        }
    }
}

// Keyed access, on fake objects laid out like this, in words: 0 the storage kind
// (byte 7), 1 the flags and class bits (byte 7), 2 the indexed elements,
// 3 the array-like size (bytes 4-7), 4 the typed array data offset,
// 5 the typed array length, 6 its kind (byte 0) and indexable length (bytes 4-7).
// Strings have their length at byte 16.

const FLAG_HAS_MAGICAL_LENGTH: u16 = 1 << 2;
const FLAG_IS_TYPED_ARRAY: u16 = 1 << 3;
const FLAG_MAY_INTERFERE: u16 = 1 << 4;
const FLAG_IS_EXTENSIBLE: u16 = 1 << 0;
const FLAG_REQUIRES_SLOW_ADD_OWN_PROPERTY: u16 = 1 << 8;
const FLAG_IS_ECMASCRIPT_FUNCTION: u16 = 1 << 6;
const FLAG_IS_PLATFORM_OBJECT: u16 = 1 << 9;
const FLAG_IS_GLOBAL_OBJECT: u16 = 1 << 10;
const FLAG_HAS_PROPERTIES_BEYOND_SHAPE: u16 = 1 << 15;
const PACKED: u8 = 0;
const NO_STORAGE: u8 = 1;
const HOLEY: u8 = 2;

fn fake_object_layout() -> RuntimeLayout {
    RuntimeLayout {
        object_indexed_elements: 16,
        object_indexed_storage_kind: 7,
        object_indexed_array_like_size: 28,
        indexed_elements_capacity: -8,
        indexed_storage_kind_none: NO_STORAGE,
        indexed_storage_kind_dictionary: 3,
        indexed_storage_kind_packed: PACKED,
        indexed_storage_kind_holey: HOLEY,
        indexed_storage_kind_shared: 8,
        indexed_elements_max_cell_capacity: 1024,
        object_flag_is_extensible: FLAG_IS_EXTENSIBLE,
        object_flag_has_magical_length: FLAG_HAS_MAGICAL_LENGTH,
        object_class: PLAIN_OBJECT_CLASS,
        object_flag_may_interfere: FLAG_MAY_INTERFERE,
        array_flags: 0,
        array_flag_length_not_writable: 1,
        array_flag_is_proxy_target: 2,
        shape_prototype: 0,
        shape_storage: 0,
        shape_extra_tag: 1,
        shape_extra_property_iterator_cache: 0,
        object_flag_is_typed_array: FLAG_IS_TYPED_ARRAY,
        object_flag_is_htmldda: HTMLDDA_FLAG,
        object_flag_is_platform_object: FLAG_IS_PLATFORM_OBJECT,
        host_object_host_class: 72,
        host_object_wrappable: 80,
        host_class_parent: 0,
        object_flag_is_global_object: FLAG_IS_GLOBAL_OBJECT,
        object_flag_has_properties_beyond_shape: FLAG_HAS_PROPERTIES_BEYOND_SHAPE,
        object_flags_preventing_direct_enumeration: 0,
        object_flag_requires_slow_add_own_property: FLAG_REQUIRES_SLOW_ADD_OWN_PROPERTY,
        named_properties_capacity: -8,
        shape_property_count: 80,
        shape_flags: 0,
        shape_flag_needs_property_filter: 0,
        typed_array_cached_data_offset: 32,
        typed_array_cached_data_offset_invalid: u64::MAX,
        typed_array_array_length: 40,
        typed_array_indexable_length: 52,
        typed_array_byte_offset: 56,
        typed_array_viewed_array_buffer: 64,
        array_buffer_shared_store_data_offset: 72,
        typed_array_kind: 48,
        typed_array_kind_tag: 0xc0,
        typed_array_kind_uint8: 0,
        typed_array_kind_uint8_clamped: 1,
        typed_array_kind_uint16: 2,
        typed_array_kind_uint32: 3,
        typed_array_kind_int8: 4,
        typed_array_kind_int16: 5,
        typed_array_kind_int32: 6,
        typed_array_kind_float32: 7,
        typed_array_kind_float64: 8,
        primitive_storage_cage_offset_mask: (1 << 48) - 1,
        big_int_is_zero: 11,
        primitive_string_length: 16,
        primitive_string_storage: 24,
        primitive_string_is_interned: 9,
        primitive_string_interned_mask: 1,
        primitive_string_deferred_kind_mask: 0b1110,
        primitive_string_deferred_kind_substring: 0b0100,
        substring_source: 24,
        substring_start: 28,
        primitive_string_deferred_kind_inline: 0b1000,
        primitive_string_deferred_kind_inline_utf16: 0b1100,
        primitive_string_inline_storage: 32,
        utf16_short_string_flag: 1,
        utf16_short_string_length_shift: 2,
        utf16_static_string_tag: 0x81,
        utf16_static_string_data: 0,
        utf16_string_data_flags: 16,
        utf16_string_data_has_utf16_storage: 1,
        utf16_string_data_storage: 24,
        single_latin1_character_strings: 0,
        function_object_builtin: 15,
        empty_string: 0,
        typeof_strings: crate::snapshot::TypeofStrings::default(),
        fly_string_cache: 0,
        fly_string_hash_multiplier: 0,
        fly_string_hash_shift: 0,
        key_concatenation_cache: 0,
        key_concatenation_cache_mask: 0,
        key_concatenation_cache_entry_size: 0,
        key_concatenation_cache_lhs: 0,
        key_concatenation_cache_rhs: 0,
        key_concatenation_cache_string: 0,
        numeric_string_cache: 0,
        numeric_string_cache_size: 0,
        large_numeric_string_cache: 0,
        large_numeric_string_cache_mask: 0,
        large_numeric_string_cache_entry_size: 0,
        large_numeric_string_cache_number: 0,
        large_numeric_string_cache_string: 0,
        environment_outer: 16,
        native_function_realm: 16,
        realm_random_number_generator_state: 8,
        string_iterator_class: 0,
        string_iterator_string: 0,
        string_iterator_position: 0,
        array_iterator_class: 0,
        array_iterator_array: 0,
        array_iterator_index: 0,
        array_iterator_kind: 0,
        proxy_object_class: 0,
        proxy_target: 0,
        proxy_handler: 0,
        date_class: DATE_CLASS,
        date_value: 16,
        data_view_class: 0,
        declarative_environment_binding_values: 48,
        declarative_environment_serial: 64,
        realm_global_object: 24,
        realm_global_declarative_environment: 32,
        executable_global_variable_caches: 8,
        global_variable_cache_size: 64,
        global_variable_cache_property_offset: 4,
        global_variable_cache_dictionary_generation: 8,
        global_variable_cache_writes_data_property: 13,
        global_variable_cache_shape: 24,
        global_variable_cache_environment_serial: 48,
        global_variable_cache_environment_binding_index: 56,
        global_variable_cache_has_environment_binding: 60,
        property_iterator_fast_path: 8,
        property_iterator_shape_is_dictionary: 9,
        property_iterator_shape_dictionary_generation: 12,
        property_iterator_shape: 16,
        property_iterator_receiver_has_magical_length: 10,
        property_iterator_prototype_chain_needs_enumeration_check: 11,
        property_iterator_indexed_property_count: 24,
        property_iterator_prototype_chain_validity: 32,
        property_iterator_property_values: 40,
        property_iterator_property_value_count: 48,
        property_iterator_property_offsets: 56,
        property_iterator_fast_path_plain_named: 1,
        property_iterator_fast_path_packed_indexed: 2,
        property_lookup_cache_data_pointer_mask: !3,
        property_lookup_cache_entry_type: 0,
        property_lookup_cache_entry_property_offset: 8,
        property_lookup_cache_entry_dictionary_generation: 4,
        property_lookup_cache_entry_writes_data_property: 13,
        property_lookup_cache_entry_shape: 24,
        property_lookup_cache_entry_prototype: 32,
        property_lookup_cache_entry_prototype_chain_validity: 40,
        property_lookup_cache_entry_type_get_missing_property: 6,
        property_lookup_cache_entry_type_add_own_property: 1,
        property_lookup_cache_entry_type_get_own_property: 3,
        property_lookup_cache_entry_type_change_own_property: 2,
        property_lookup_cache_entry_type_get_property_in_prototype_chain: 5,
        // NB: Fake cells keep their class in their first word: the mask
        //     keeps every bit, so the block of a fake cell is the cell.
        cell_block_mask: u64::MAX,
        block_class_offset: 0,
        block_class_tail_tag: 1,
        class_cell_size: 0,
        class_object_methods: 8,
        object_methods_get_prototype_of: 0,
        object_methods_property_enumeration_check: 0,
        object_methods_is_extensible: 0,
        // NB: Tests that look in the VM's keyed lookup cache set its entries.
        keyed_lookup_cache_entries: 0,
        keyed_store_cache_entries: 0,
        keyed_lookup_cache_name: 48,
        keyed_lookup_cache_enumerable: 13,
        property_lookup_cache_polymorphic_tag: 1,
        property_lookup_cache_polymorphic_entry_count: 4,
        property_lookup_cache_entry_size: 64,
        property_lookup_cache_entry_key: 48,
        property_lookup_cache_entry_new_shape: 16,
    }
}

/// An array with `elements` in a buffer of `capacity` elements (at least
/// as many), whose array-like size is `size`.
struct FakeArray {
    object: Vec<u64>,
    buffer: Vec<u64>,
}

impl FakeArray {
    fn new(flags: u16, kind: u8, size: u32, elements: &[u64], capacity: usize) -> Self {
        let mut buffer = vec![capacity as u64];
        buffer.extend(elements);
        buffer.resize(capacity + 1, value::EMPTY);
        let mut array = Self {
            object: vec![0; 8],
            buffer,
        };
        array.object[0] = u64::from(kind) << 56;
        array.object[1] = u64::from(flags);
        array.object[2] = array.buffer.as_ptr().wrapping_add(1) as u64;
        array.object[3] = u64::from(size) << 32;
        array
    }

    fn value(&self) -> u64 {
        u64::from(value::OBJECT_TAG) << 48 | self.object.as_ptr() as u64
    }
}

/// A fake cell with `words`, in the low fake heap so that other cells can
/// point to it compressed (see `fake_heap::low_cell()`).
fn low_cell(words: &[u64]) -> &'static mut [u64] {
    super::fake_heap::low_cell(words)
}

/// The compressed pointer to the low fake cell `cell`.
fn compressed(cell: &[u64]) -> u64 {
    super::fake_heap::low_compressed(cell.as_ptr() as u64)
}

/// A typed array of `kind` over `data`.
fn fake_typed_array(kind: u8, data: &[u8], length: u32) -> Vec<u64> {
    let mut object = vec![0; 8];
    object[1] = u64::from(FLAG_IS_TYPED_ARRAY) | u64::from(fake_object_layout().typed_array_kind_tag | kind) << 56;
    object[4] = data.as_ptr() as u64 - PRIMITIVE_STORAGE_CAGE_BASE;
    object[5] = u64::from(length);
    object[6] = u64::from(kind) | u64::from(length) << 32;
    object
}

fn object_value(object: &[u64]) -> u64 {
    u64::from(value::OBJECT_TAG) << 48 | object.as_ptr() as u64
}

fn get_by_value(base: u64, index: u64) -> u64 {
    run_instruction(get_element_of_argument(0), &[base, index])
}

fn put_by_value_program() -> Program {
    assemble_without_labels(vec![
        Instruction::Enter,
        Instruction::PutByValue {
            keyed_feedback: 0,
            base: argument(0),
            property: argument(1),
            src: argument(2),
            kind: 0,
            cache: 0,
        },
        Instruction::Return { value: c(0) },
    ])
}

/// Runs a PutByValue, and returns how often it took the slow path, or
/// `u64::MAX` if it exited.
fn put_by_value(base: u64, index: u64, src: u64) -> u64 {
    let program = put_by_value_program();
    let (result, machine) = run_program(&program, &[base, index, src], |_| {});
    if result.status == crate::code::JitStatus::Resume as u64 {
        return u64::MAX;
    }
    assert_eq!(result.status, RETURNED);
    machine.vm[VM_SLOW_PUTS_WORD]
}

#[test]
fn get_by_value_on_arrays() {
    let elements = [value::int32(10), value::int32(11), value::EMPTY, value::int32(13)];
    let packed = FakeArray::new(FLAG_HAS_MAGICAL_LENGTH, PACKED, 4, &elements, 4);
    for (index, expected) in [
        (0, value::int32(10)),
        (3, value::int32(13)),
        // NB: Returning the empty value returns undefined.
        (2, value::UNDEFINED),
        (4, MARKER),
        (-1, MARKER),
    ] {
        assert_eq!(
            get_by_value(packed.value(), value::int32(index)),
            expected,
            "packed [{index}]"
        );
    }
    assert_eq!(get_by_value(packed.value(), double(1.0)), MARKER);
    assert_eq!(get_by_value(packed.value(), value::UNDEFINED), MARKER);
    assert_eq!(get_by_value(value::int32(1), value::int32(0)), MARKER);
    let interfering = FakeArray::new(FLAG_MAY_INTERFERE, PACKED, 4, &elements, 4);
    assert_eq!(get_by_value(interfering.value(), value::int32(0)), MARKER);
    // The capacity bounds the access even if the size claims more.
    let short = FakeArray::new(0, PACKED, 8, &elements, 4);
    assert_eq!(get_by_value(short.value(), value::int32(5)), MARKER);

    let holey = FakeArray::new(0, HOLEY, 4, &elements, 4);
    assert_eq!(get_by_value(holey.value(), value::int32(1)), value::int32(11));
    assert_eq!(get_by_value(holey.value(), value::int32(2)), MARKER);
    let mut without_buffer = FakeArray::new(0, HOLEY, 4, &elements, 4);
    without_buffer.object[2] = 0;
    assert_eq!(get_by_value(without_buffer.value(), value::int32(1)), MARKER);
    let dictionary = FakeArray::new(0, 3, 4, &elements, 4);
    assert_eq!(get_by_value(dictionary.value(), value::int32(1)), MARKER);
}

#[test]
fn elements_checks_include_the_object_flags() {
    use keyed_feedback_bits::{HOLEY as SAW_HOLES, INT32_INDEX, PACKED as SAW_PACKED, SHARED_ELEMENTS};

    let program = assemble_returning_r5(get_element_of_argument(0));
    for feedback in [
        SAW_PACKED,
        SAW_HOLES,
        SAW_PACKED | SHARED_ELEMENTS,
        SAW_HOLES | SHARED_ELEMENTS,
    ] {
        let (snapshot, compiled) = compile_program(&program, |snapshot| {
            snapshot.executables[0].feedback.keyed = snapshot.add(&[KeyedFeedbackSnapshot {
                bits: INT32_INDEX | feedback,
            }]);
        });
        let accepts = |storage, flags| {
            let array = FakeArray::new(flags, storage, 1, &[value::TRUE], 1);
            let (result, _) = run_compiled_program(&snapshot, &compiled, &[array.value(), value::int32(0)], |_| {});
            result.status == RETURNED
        };
        let shared = snapshot.runtime.layout.indexed_storage_kind_shared;
        for storage in [PACKED, HOLEY, shared] {
            assert!(!accepts(storage, FLAG_MAY_INTERFERE));
            assert!(!accepts(storage, FLAG_IS_TYPED_ARRAY));
        }
        let flags = FLAG_HAS_MAGICAL_LENGTH | FLAG_IS_EXTENSIBLE;
        assert!(accepts(PACKED, flags));
        assert_eq!(accepts(HOLEY, flags), feedback & SAW_HOLES != 0);
        assert_eq!(accepts(shared, flags), feedback & SHARED_ELEMENTS != 0);
    }
}

#[test]
fn arrays_without_storage_pass_the_elements_check_but_have_no_capacity() {
    use crate::code::SiteKind;

    let program = assemble_returning_r5(get_element_of_argument(0));
    for kind in [keyed_feedback_bits::PACKED, keyed_feedback_bits::HOLEY] {
        let (snapshot, compiled) = compile_program(&program, |snapshot| {
            snapshot.executables[0].feedback.keyed = snapshot.add(&[KeyedFeedbackSnapshot {
                bits: keyed_feedback_bits::INT32_INDEX | kind,
            }]);
        });
        let exit = |flags| {
            let mut array = FakeArray::new(flags, NO_STORAGE, 0, &[], 0);
            array.object[2] = 0;
            let (_, machine) = run_compiled_program(&snapshot, &compiled, &[array.value(), value::int32(0)], |_| {});
            let site = machine.state.borrow().exits_taken[0];
            compiled.artifact().site(site).kind()
        };
        assert_eq!(exit(FLAG_HAS_MAGICAL_LENGTH), SiteKind::Exit(ExitKind::OutOfBounds));
        assert_eq!(exit(0), SiteKind::Exit(ExitKind::BadElements));
        assert_eq!(
            exit(FLAG_HAS_MAGICAL_LENGTH | FLAG_MAY_INTERFERE),
            SiteKind::Exit(ExitKind::BadElements)
        );
    }
}

#[test]
fn get_by_value_on_typed_arrays() {
    let bytes: Vec<u8> = (0..32u8).map(|byte| byte.wrapping_mul(37).wrapping_add(200)).collect();
    let word = |offset: usize, size: usize| {
        let mut buffer = [0u8; 8];
        buffer[..size].copy_from_slice(&bytes[offset..offset + size]);
        u64::from_le_bytes(buffer)
    };
    for kind in 0..=8u8 {
        let array = fake_typed_array(kind, &bytes, 3);
        for index in [0usize, 2] {
            let expected = match kind {
                0 | 1 => value::int32(i32::from(bytes[index])),
                2 => value::int32(i32::from(word(2 * index, 2) as u16)),
                3 => {
                    let element = word(4 * index, 4) as u32;
                    match i32::try_from(element) {
                        Ok(element) => value::int32(element),
                        Err(_) => f64::from(element).to_bits(),
                    }
                }
                4 => value::int32(i32::from(bytes[index] as i8)),
                5 => value::int32(i32::from(word(2 * index, 2) as u16 as i16)),
                6 => value::int32(word(4 * index, 4) as u32 as i32),
                7 => box_number(f64::from(f32::from_bits(word(4 * index, 4) as u32))),
                _ => box_number(f64::from_bits(word(8 * index, 8))),
            };
            assert_eq!(
                get_by_value(object_value(&array), value::int32(index as i32)),
                expected,
                "kind {kind} [{index}]"
            );
        }
        assert_eq!(
            get_by_value(object_value(&array), value::int32(3)),
            MARKER,
            "kind {kind} [3]"
        );
    }
    // Float64 elements box like numbers.
    let doubles = [3.0f64, -0.0, f64::NAN, 0.25];
    let data = doubles
        .iter()
        .flat_map(|number| number.to_le_bytes())
        .collect::<Vec<_>>();
    let array = fake_typed_array(8, &data, 4);
    let results = (0..4)
        .map(|index| get_by_value(object_value(&array), value::int32(index)))
        .collect::<Vec<_>>();
    assert_eq!(
        results,
        [value::int32(3), NEGATIVE_ZERO, CANONICAL_NAN, 0.25f64.to_bits()]
    );
    let mut detached = fake_typed_array(0, &data, 4);
    detached[4] = u64::MAX;
    detached[6] = 0;
    assert_eq!(get_by_value(object_value(&detached), value::int32(0)), MARKER);
}

#[test]
fn typed_array_checks_require_both_the_tag_and_the_kind() {
    use crate::code::SiteKind;

    let program = assemble_returning_r5(get_element_of_argument(0));
    for kind in 0..=8u8 {
        let (snapshot, compiled) = compile_program(&program, |snapshot| {
            snapshot.executables[0].feedback.keyed = snapshot.add(&[KeyedFeedbackSnapshot {
                bits: keyed_feedback_bits::INT32_INDEX
                    | 1 << (keyed_feedback_bits::TYPED_ARRAY_SHIFT + u32::from(kind)),
            }]);
        });
        let exit = |array: &[u64]| {
            let (_, machine) =
                run_compiled_program(&snapshot, &compiled, &[object_value(array), value::int32(0)], |_| {});
            let site = machine.state.borrow().exits_taken[0];
            compiled.artifact().site(site).kind()
        };
        let data = [0; 8];
        let mut array = fake_typed_array(kind, &data, 1);
        // An ordinary object, a builtin or an ECMAScript function can have the same low bits.
        for bits in [kind, 0x40 | kind, 0x80 | kind] {
            array[1] = u64::from(bits) << 56;
            assert_eq!(exit(&array), SiteKind::Exit(ExitKind::BadElements));
        }
        let other = fake_typed_array((kind + 1) % 9, &data, 1);
        assert_eq!(exit(&other), SiteKind::Exit(ExitKind::BadElements));
    }
}

#[test]
fn typed_array_accesses_with_constant_indices() {
    for kind in 0..=8u8 {
        for index in [0, 2, 3, -1, i32::MAX, i32::MIN] {
            let mut data = vec![0u8; 32];
            let array = fake_typed_array(kind, &data, 3);
            let program = assemble_without_labels(vec![
                Instruction::Enter,
                Instruction::PutByValue {
                    keyed_feedback: 0,
                    base: argument(0),
                    property: c(1),
                    src: argument(1),
                    kind: 0,
                    cache: 0,
                },
                Instruction::GetByValue {
                    keyed_feedback: 0,
                    dst: r(5),
                    base: argument(0),
                    property: c(1),
                    cache: 0,
                },
                Instruction::Return { value: r(5) },
            ]);
            // NB: Accesses speculated on the elements kind take constant
            //     indices as constants, and exit out of bounds.
            let (result, machine) = run_program_with_snapshot(
                &program,
                &[object_value(&array), value::int32(77)],
                |snapshot| {
                    let constants = snapshot.executables[0].constants;
                    snapshot[constants][1] = value::int32(index);
                    snapshot.executables[0].feedback.keyed = snapshot.add(&[KeyedFeedbackSnapshot {
                        bits: keyed_feedback_bits::INT32_INDEX
                            | 1 << (keyed_feedback_bits::TYPED_ARRAY_SHIFT + u32::from(kind)),
                    }]);
                },
                |_| {},
            );
            let context = format!("kind {kind} [{index}]");
            assert_eq!(machine.vm[VM_SLOW_PUTS_WORD], 0, "{context}");
            if (0..3).contains(&index) {
                assert_eq!(result, returned(value::int32(77)), "{context}");
                let bytes = match kind {
                    0 | 1 | 4 => vec![77],
                    2 | 5 => 77u16.to_le_bytes().to_vec(),
                    3 | 6 => 77u32.to_le_bytes().to_vec(),
                    7 => 77f32.to_le_bytes().to_vec(),
                    _ => 77f64.to_le_bytes().to_vec(),
                };
                let offset = index as usize * bytes.len();
                assert_eq!(&data[offset..offset + bytes.len()], bytes.as_slice(), "{context}");
                data[offset..offset + bytes.len()].fill(0);
            } else {
                assert_eq!(result.status, crate::code::JitStatus::Resume as u64, "{context}");
            }
            assert!(data.iter().all(|byte| *byte == 0), "{context}");
        }
    }
}

#[test]
fn put_by_value_on_arrays() {
    let elements = [value::int32(10), value::EMPTY, value::int32(12)];
    let packed = FakeArray::new(0, PACKED, 3, &elements, 3);
    assert_eq!(put_by_value(packed.value(), value::int32(2), value::TRUE), 0);
    assert_eq!(packed.buffer[3], value::TRUE);
    // Appends exit for arrays that push could not append to, like this one,
    // which is not extensible.
    assert_eq!(put_by_value(packed.value(), value::int32(3), value::TRUE), u64::MAX);
    assert_eq!(put_by_value(packed.value(), value::int32(4), value::TRUE), 1);
    assert_eq!(put_by_value(packed.value(), value::UNDEFINED, value::TRUE), 1);

    let holey = FakeArray::new(0, HOLEY, 3, &elements, 3);
    assert_eq!(put_by_value(holey.value(), value::int32(0), value::NULL), 0);
    assert_eq!(holey.buffer[1], value::NULL);
    // Holes are filled by the slow path.
    assert_eq!(put_by_value(holey.value(), value::int32(1), value::NULL), 1);
    assert_eq!(holey.buffer[2], value::EMPTY);
    let interfering = FakeArray::new(FLAG_MAY_INTERFERE, PACKED, 3, &elements, 3);
    assert_eq!(put_by_value(interfering.value(), value::int32(0), value::NULL), 1);
}

#[test]
fn storing_a_cell_dirties_only_the_card_of_the_array_slot() {
    let packed = FakeArray::new(0, PACKED, 129, &[value::TRUE; 129], 129);
    let buffer = super::fake_heap::cell(&packed.buffer);
    let array = super::fake_heap::cell(&packed.object);
    let elements = buffer.as_mut_ptr().wrapping_add(1) as u64;
    array[2] = elements;
    let array_value = super::fake_heap::object_value(array.as_ptr() as u64);
    let mut cards = [0u8; 3];
    let (snapshot, compiled) = compile_program(&put_by_value_program(), |snapshot| {
        // NB: Make the card containing element zero the first byte of our test table.
        super::fake_heap::use_in(&mut snapshot.runtime);
        snapshot.runtime.card_shift = 9;
        let first = (elements - snapshot.runtime.heap_region_base) >> snapshot.runtime.card_shift;
        snapshot.runtime.card_table = cards.as_mut_ptr() as u64 - first;
    });
    let store = |index, value| {
        let arguments = [array_value, value::int32(index), value];
        let (result, machine) = run_compiled_program(&snapshot, &compiled, &arguments, |_| {});
        assert_eq!(result.status, RETURNED);
        assert_eq!(machine.vm[VM_SLOW_PUTS_WORD], 0);
        assert_eq!(buffer[index as usize + 1], value);
    };
    store(0, value::NULL);
    assert_eq!(cards, [0, 0, 0]);
    store(128, array_value);
    assert_eq!(cards, [0, 0, 1]);
    store(64, array_value);
    assert_eq!(cards, [0, 1, 1]);
    store(0, array_value);
    assert_eq!(cards, [1, 1, 1]);
}

#[test]
fn put_by_value_on_typed_arrays() {
    let mut data = vec![0u8; 32];
    for (kind, src, expected) in [
        (0u8, value::int32(300), vec![44u8]),
        (0, double(257.9), vec![1]),
        (0, double(-1.9), vec![255]),
        (0, double(f64::INFINITY), vec![0]),
        (0, CANONICAL_NAN, vec![0]),
        (4, value::int32(-1), vec![255]),
        (1, value::int32(300), vec![255]),
        (1, value::int32(-5), vec![0]),
        (1, value::int32(77), vec![77]),
        (1, double(-0.5), vec![0]),
        (1, NEGATIVE_ZERO, vec![0]),
        (1, double(0.5), vec![0]),
        (1, double(1.5), vec![2]),
        (1, double(2.5), vec![2]),
        (1, double(254.5), vec![254]),
        (1, double(255.5), vec![255]),
        (1, double(f64::INFINITY), vec![255]),
        (1, double(f64::NEG_INFINITY), vec![0]),
        (1, CANONICAL_NAN, vec![0]),
        (2, value::int32(0x12345), vec![0x45, 0x23]),
        (5, double(-2.5), vec![0xfe, 0xff]),
        (6, value::int32(-2), vec![0xfe, 0xff, 0xff, 0xff]),
        (6, double(2_147_483_648.0), vec![0, 0, 0, 0x80]),
        (6, double(1e300), vec![0, 0, 0, 0]),
        (3, double(4_294_967_297.0), vec![1, 0, 0, 0]),
        (8, value::int32(2), 2.0f64.to_le_bytes().to_vec()),
        (8, double(0.5), 0.5f64.to_le_bytes().to_vec()),
        (7, value::int32(3), 3.0f32.to_le_bytes().to_vec()),
        (7, double(0.1), 0.1f32.to_le_bytes().to_vec()),
        (7, CANONICAL_NAN, f32::NAN.to_le_bytes().to_vec()),
        (8, CANONICAL_NAN, CANONICAL_NAN.to_le_bytes().to_vec()),
    ] {
        data.fill(0xAA);
        let array = fake_typed_array(kind, &data, 2);
        assert_eq!(
            put_by_value(object_value(&array), value::int32(1), src),
            0,
            "kind {kind} {src:#x}"
        );
        let size = expected.len();
        assert_eq!(&data[size..2 * size], expected.as_slice(), "kind {kind} {src:#x}");
        assert!(data[..size].iter().all(|byte| *byte == 0xAA), "kind {kind} {src:#x}");
    }
    // Non-numeric values still take the slow path.
    for (kind, src) in [
        (0u8, value::TRUE),
        (1, value::TRUE),
        (7, value::UNDEFINED),
        (0, value::UNDEFINED),
    ] {
        data.fill(0xAA);
        let array = fake_typed_array(kind, &data, 2);
        assert_eq!(
            put_by_value(object_value(&array), value::int32(1), src),
            1,
            "kind {kind} {src:#x}"
        );
        assert!(data.iter().all(|byte| *byte == 0xAA), "kind {kind} {src:#x}");
    }
    let array = fake_typed_array(0, &data, 2);
    assert_eq!(put_by_value(object_value(&array), value::int32(2), value::int32(1)), 1);
}

#[test]
fn get_length() {
    let get_length = |base: u64| {
        run_instruction(
            Instruction::GetLength {
                keyed_feedback: 0,
                dst: r(5),
                base: argument(0),
                cache: 0,
            },
            &[base],
        )
    };
    let array = FakeArray::new(FLAG_HAS_MAGICAL_LENGTH, PACKED, 7, &[], 0);
    assert_eq!(get_length(array.value()), value::int32(7));
    let huge = FakeArray::new(FLAG_HAS_MAGICAL_LENGTH, HOLEY, 0x8000_0001, &[], 0);
    // NB: Lengths that are no int32 take the slow path.
    assert_eq!(get_length(huge.value()), MARKER);
    let plain = FakeArray::new(0, PACKED, 7, &[], 0);
    assert_eq!(get_length(plain.value()), MARKER);
    let string = [0u64, 0, 5, 0];
    assert_eq!(
        get_length(u64::from(STRING_TAG) << 48 | string.as_ptr() as u64),
        value::int32(5)
    );
    let huge_string = [0u64, 0, 0x8000_0000, 0];
    assert_eq!(
        get_length(u64::from(STRING_TAG) << 48 | huge_string.as_ptr() as u64),
        MARKER
    );
    assert_eq!(get_length(value::int32(1)), MARKER);
}

// Objects also have their shape at word 6 and their named properties at
// word 7. Key snapshots of for-in loops have the fast path kind (byte 8),
// whether the shape is a dictionary (byte 9) and its dictionary generation
// (bytes 12-15) in word 1, the shape at word 2, the indexed property count
// at word 3, the prototype chain validity at word 4 (both compressed), and the keys and their
// count at words 5 and 6. Shapes have their dictionary generation at byte 84.

/// A for-in key snapshot of `keys` for objects with `shape`.
struct FakeKeySnapshot {
    words: Vec<u64>,
    keys: Vec<u64>,
}

impl FakeKeySnapshot {
    fn new(fast_path: u8, shape: &[u64], keys: &[u64]) -> Box<Self> {
        let mut snapshot = Box::new(Self {
            words: vec![0; 8],
            keys: keys.to_vec(),
        });
        snapshot.words[1] = u64::from(fast_path);
        snapshot.words[2] = compressed(shape);
        snapshot.words[5] = snapshot.keys.as_ptr() as u64;
        snapshot.words[6] = keys.len() as u64;
        snapshot
    }

    fn value(&self) -> u64 {
        0xFFF8 << 48 | self.words.as_ptr() as u64
    }
}

/// The program running ObjectPropertyIteratorNext with the arguments, which ends with `written`.
fn property_iterator_next_program(written: Operand) -> Program {
    assemble_without_labels(vec![
        Instruction::Enter,
        Instruction::ObjectPropertyIteratorNext {
            dst_value: r(5),
            dst_done: r(6),
            receiver: argument(0),
            keys: argument(1),
            cursor: argument(2),
        },
        // NB: Unlike Return, End returns the empty value as is.
        Instruction::End { value: written },
    ])
}

/// Runs ObjectPropertyIteratorNext with `receiver`, `keys` and `cursor`,
/// built with its slow path (as after an exit there); returns the value,
/// done flag and cursor it wrote, and how often the slow path ran.
fn property_iterator_next(receiver: u64, keys: u64, cursor: u64) -> (u64, u64, u64, u64) {
    let run = |written: Operand| {
        let program = property_iterator_next_program(written);
        let pc = program.offsets[1];
        let (result, machine) = run_program_with_snapshot(
            &program,
            &[receiver, keys, cursor],
            |snapshot| snapshot.executables[0].exit_sites = snapshot.add(&[(pc, ExitKind::SlowPath)]),
            |_| {},
        );
        assert_eq!(result.status, RETURNED);
        (result.value, machine.vm[VM_SLOW_PUTS_WORD])
    };
    let (value, slow_paths) = run(r(5));
    (value, run(r(6)).0, run(argument(2)).0, slow_paths)
}

/// Whether ObjectPropertyIteratorNext with `receiver`, `keys` and `cursor`,
/// built before any exit there, exits instead of running its slow path.
fn property_iterator_next_exits(receiver: u64, keys: u64, cursor: u64) -> bool {
    let program = property_iterator_next_program(r(5));
    let (result, machine) = run_program(&program, &[receiver, keys, cursor], |_| {});
    assert_eq!(machine.vm[VM_SLOW_PUTS_WORD], 0);
    if result.status == crate::code::JitStatus::Resume as u64 {
        return true;
    }
    assert_eq!(result.status, RETURNED);
    false
}

#[test]
fn property_iterator_next_reads_key_snapshots() {
    let shape = low_cell(&[0; 12]);
    let mut object = FakeArray::new(0, PACKED, 2, &[], 2);
    object.object[6] = compressed(shape);
    let keys = [value::int32(100), value::int32(101)];
    let named = FakeKeySnapshot::new(1, &shape, &keys);
    let empty = value::EMPTY;

    // Keys while there are some, then done.
    assert_eq!(
        property_iterator_next(object.value(), named.value(), value::int32(0)),
        (keys[0], value::FALSE, value::int32(1), 0)
    );
    assert_eq!(
        property_iterator_next(object.value(), named.value(), value::int32(1)),
        (keys[1], value::FALSE, value::int32(2), 0)
    );
    assert_eq!(
        property_iterator_next(object.value(), named.value(), value::int32(2)),
        (empty, value::TRUE, value::int32(2), 0)
    );

    // Other shapes, cursors and receivers are slow, and exit until an exit was taken there.
    let other_shape = low_cell(&[0; 12]);
    let other = FakeKeySnapshot::new(1, other_shape, &keys);
    assert!(!property_iterator_next_exits(
        object.value(),
        named.value(),
        value::int32(0)
    ));
    assert!(property_iterator_next_exits(
        object.value(),
        other.value(),
        value::int32(0)
    ));
    assert!(property_iterator_next_exits(
        value::int32(1),
        named.value(),
        value::int32(0)
    ));
    assert_eq!(
        property_iterator_next(object.value(), other.value(), value::int32(0)).3,
        1
    );
    assert_eq!(property_iterator_next(object.value(), named.value(), double(1.0)).3, 1);
    assert_eq!(
        property_iterator_next(value::int32(1), named.value(), value::int32(0)).3,
        1
    );
    let none = FakeKeySnapshot::new(0, &shape, &keys);
    assert_eq!(
        property_iterator_next(object.value(), none.value(), value::int32(0)).3,
        1
    );

    // An invalidated prototype chain is slow.
    let validity = low_cell(&[1]);
    let mut checked = FakeKeySnapshot::new(1, &shape, &keys);
    checked.words[4] = compressed(validity);
    assert_eq!(
        property_iterator_next(object.value(), checked.value(), value::int32(0)).3,
        0
    );
    validity[0] = 0;
    std::hint::black_box(&validity);
    assert_eq!(
        property_iterator_next(object.value(), checked.value(), value::int32(0)).3,
        1
    );

    // Packed indexed snapshots need as many packed elements as they saw.
    let mut indexed = FakeKeySnapshot::new(2, &shape, &keys);
    indexed.words[3] = 2;
    assert_eq!(
        property_iterator_next(object.value(), indexed.value(), value::int32(0)).3,
        0
    );
    indexed.words[3] = 3;
    assert_eq!(
        property_iterator_next(object.value(), indexed.value(), value::int32(0)).3,
        1
    );
}

// Environments have their outer environment at word 2, the binding values
// at word 6 and the serial number at word 8. Realms
// have the global object at word 3 and the global declarative environment
// at word 4. The frame has the variable environment at word 12, and the
// fake VM has the current realm at word 7.

struct FakeEnvironment {
    words: &'static mut [u64],
    values: Vec<u64>,
}

impl FakeEnvironment {
    fn new(values: &[u64], outer: Option<&FakeEnvironment>) -> Box<Self> {
        let environment = Box::new(Self {
            words: super::fake_heap::cell(&[0; 10]),
            values: values.to_vec(),
        });
        environment.words[2] = outer.map_or(0, |outer| super::fake_heap::compressed(outer.address()));
        environment.words[6] = environment.values.as_ptr() as u64;
        environment
    }

    fn address(&self) -> u64 {
        self.words.as_ptr() as u64
    }
}

/// Runs `instructions` with the lexical and variable environments set. `exits` are
/// the exits taken before, by the index of their instruction.
fn run_with_environments(
    instructions: Vec<Instruction<'static>>,
    arguments: &[u64],
    lexical: &FakeEnvironment,
    variable: &FakeEnvironment,
    exits: &[(usize, ExitKind)],
) -> JitResult {
    let program = assemble_without_labels(instructions);
    let exit_sites = exits
        .iter()
        .map(|(index, kind)| (program.offsets[*index], *kind))
        .collect::<Vec<_>>();
    let (result, _) = run_program_with_snapshot(
        &program,
        arguments,
        |snapshot| {
            snapshot.executables[0].exit_sites = snapshot.add(&exit_sites);
            super::fake_heap::use_in(&mut snapshot.runtime);
        },
        |machine| {
            machine.frame[1] = lexical.address();
            machine.frame[12] = variable.address();
        },
    );
    result
}

fn coordinate(hops: u32, index: u32) -> EnvironmentCoordinate {
    EnvironmentCoordinate { hops, index }
}

#[test]
fn bindings() {
    let outer = FakeEnvironment::new(&[value::int32(1), value::EMPTY, value::int32(3), value::int32(4)], None);
    let middle = FakeEnvironment::new(&[value::int32(5)], Some(&outer));
    let inner = FakeEnvironment::new(&[value::int32(9)], Some(&middle));
    let get = |hops, index, initialized, exits: &[(usize, ExitKind)]| {
        let get = if initialized {
            Instruction::GetInitializedBinding {
                value_feedback: 0,
                dst: r(5),
                cache: coordinate(hops, index),
            }
        } else {
            Instruction::GetBinding {
                value_feedback: 0,
                dst: r(5),
                cache: coordinate(hops, index),
            }
        };
        run_with_environments(
            vec![Instruction::Enter, get, Instruction::Return { value: r(5) }],
            &[],
            &inner,
            &outer,
            exits,
        )
    };
    let uninitialized_exit = [(1, ExitKind::Uninitialized)];
    assert_eq!(get(0, 0, false, &[]), returned(value::int32(9)));
    assert_eq!(get(1, 0, true, &[]), returned(value::int32(5)));
    assert_eq!(get(2, 3, false, &[]), returned(value::int32(4)));
    assert_eq!(get(2, 1, false, &[]).status, RESUME, "uninitialized bindings exit");
    assert_eq!(
        get(2, 1, false, &uninitialized_exit).status,
        EXIT_INTERPRETER,
        "uninitialized bindings throw where they exited before"
    );
    // Initialized bindings are never checked; the returned empty value becomes undefined.
    assert_eq!(get(2, 1, true, &[]), returned(value::UNDEFINED));

    // A direct store needs only the slot value, even with no binding flags.
    let set = |hops, index| {
        let set = Instruction::SetLexicalBinding {
            src: argument(0),
            cache: coordinate(hops, index),
        };
        run_with_environments(
            vec![Instruction::Enter, set, Instruction::Return { value: c(0) }],
            &[value::int32(77)],
            &inner,
            &outer,
            &[],
        )
    };
    assert_eq!(set(0, 0), returned(value::int32(0)));
    assert_eq!(inner.values[0], value::int32(77));
    assert_eq!(set(2, 3), returned(value::int32(0)));
    assert_eq!(outer.values[3], value::int32(77));
    assert_eq!(set(2, 0), returned(value::int32(0)));
    assert_eq!(outer.values[0], value::int32(77));
    assert_eq!(set(2, 1).status, EXIT_INTERPRETER);
    assert_eq!(outer.values[1], value::EMPTY);

    // Initialization stores unconditionally.
    let result = run_with_environments(
        vec![
            Instruction::Enter,
            Instruction::InitializeLexicalBinding {
                src: argument(0),
                cache: coordinate(1, 0),
            },
            Instruction::Return { value: c(0) },
        ],
        &[value::TRUE],
        &inner,
        &outer,
        &[],
    );
    assert_eq!(result, returned(value::int32(0)));
    assert_eq!(middle.values[0], value::TRUE);
}

/// A realm with a global object and a global declarative environment, and
/// an executable with one global variable cache.
struct FakeGlobals {
    realm: Vec<u64>,
    object: Vec<u64>,
    named_properties: Vec<u64>,
    shape: &'static mut [u64],
    environment: Box<FakeEnvironment>,
    executable: Vec<u64>,
    caches: Vec<u64>,
}

impl FakeGlobals {
    fn new() -> Box<Self> {
        let mut globals = Box::new(Self {
            realm: vec![0; 8],
            object: vec![0; 8],
            named_properties: vec![value::int32(10), u64::from(0xFFFC_u16) << 48 | 0x1000, value::int32(12)],
            shape: low_cell(&[0; 12]),
            environment: FakeEnvironment::new(&[value::int32(20), value::EMPTY, value::int32(22)], None),
            executable: vec![0; 4],
            caches: vec![0; 16],
        });
        globals.object[6] = compressed(globals.shape);
        globals.object[7] = globals.named_properties.as_ptr() as u64;
        globals.shape[10] = 7 << 32;
        globals.environment.words[8] = 99;
        globals.realm[3] = globals.object.as_ptr() as u64;
        globals.realm[4] = globals.environment.address();
        globals.executable[1] = globals.caches.as_ptr() as u64;
        globals
    }

    /// Points cache 1 at named property `offset` of the global object, or
    /// at global binding `binding` if `shape_matches` is false.
    fn set_cache(&mut self, shape_matches: bool, offset: u32, binding: Option<u32>, writes: bool) {
        let cache = &mut self.caches[8..16];
        cache.fill(0);
        cache[0] = u64::from(offset) << 32;
        cache[1] = 7 | u64::from(writes) << 40;
        cache[3] = if shape_matches { self.shape.as_ptr() as u64 } else { 1 };
        cache[6] = 99;
        if let Some(binding) = binding {
            cache[7] = u64::from(binding) | 1 << 32;
        }
    }

    fn run(&self, instruction: Instruction<'static>, arguments: &[u64]) -> (JitResult, u64) {
        let program = assemble_returning_r5(instruction.clone());
        let (result, machine) = run_program(&program, arguments, |machine| {
            machine.frame[4] = self.executable.as_ptr() as u64;
            machine.vm[VM_CURRENT_REALM_WORD] = self.realm.as_ptr() as u64;
        });
        (result, machine.vm[VM_SLOW_PUTS_WORD])
    }

    fn get(&self) -> u64 {
        let (result, _) = self.run(
            Instruction::GetGlobal {
                value_feedback: 0,
                dst: r(5),
                identifier: crate::bytecode::IdentifierTableIndex(0),
                cache: 1,
            },
            &[],
        );
        assert_eq!(result.status, RETURNED);
        result.value
    }

    /// Sets the global to `value`; returns how often the slow path ran.
    fn set(&self, value: u64) -> u64 {
        let (result, slow_paths) = self.run(
            Instruction::SetGlobal {
                identifier: crate::bytecode::IdentifierTableIndex(0),
                src: argument(0),
                cache: 1,
            },
            &[value],
        );
        assert_eq!(result.status, RETURNED);
        slow_paths
    }
}

#[test]
fn global_variables() {
    let mut globals = FakeGlobals::new();
    globals.set_cache(true, 2, None, true);
    assert_eq!(globals.get(), value::int32(12));
    assert_eq!(globals.set(value::TRUE), 0);
    assert_eq!(globals.named_properties[2], value::TRUE);
    // Accessors are slow.
    globals.set_cache(true, 1, None, true);
    assert_eq!(globals.get(), MARKER);
    assert_eq!(globals.set(value::TRUE), 1);
    // So are entries that do not write data properties.
    globals.set_cache(true, 0, None, false);
    assert_eq!(globals.get(), value::int32(10));
    assert_eq!(globals.set(value::TRUE), 1);
    assert_eq!(globals.named_properties[0], value::int32(10));
    // A different dictionary generation misses like a different shape.
    globals.set_cache(true, 0, Some(2), true);
    globals.shape[10] = 8 << 32;
    assert_eq!(globals.get(), value::int32(22));
    globals.shape[10] = 7 << 32;

    // Global declarative environment bindings.
    globals.set_cache(false, 0, Some(0), true);
    assert_eq!(globals.get(), value::int32(20));
    assert_eq!(globals.set(value::NULL), 0);
    assert_eq!(globals.environment.values[0], value::NULL);
    globals.set_cache(false, 0, Some(1), true);
    assert_eq!(globals.get(), MARKER);
    assert_eq!(globals.set(value::NULL), 1);
    globals.set_cache(false, 0, None, true);
    assert_eq!(globals.get(), MARKER);

    // Caches for another global declarative environment are slow.
    globals.set_cache(true, 2, None, true);
    globals.caches[14] = 98;
    assert_eq!(globals.get(), MARKER);
    assert_eq!(globals.set(value::NULL), 1);
}

/// Runs `instruction` with the global variable cache 1 the snapshot has
/// set to `cache`, for the realm of `globals` whose global declarative
/// environment has the serial number `serial`.
fn run_with_global_cache(
    globals: &FakeGlobals,
    instruction: &Instruction<'static>,
    arguments: &[u64],
    cache: crate::snapshot::GlobalCacheSnapshot,
    serial: u64,
) -> JitResult {
    let program = assemble_returning_r5(instruction.clone());
    // NB: The code accesses the global variables directly, without the
    //     realm or the executable's caches.
    let (result, _) = run_program_with_snapshot(
        &program,
        arguments,
        |snapshot| {
            snapshot.executables[0].globals = Some(crate::snapshot::GlobalsSnapshot {
                object: crate::snapshot::CellId::from_address(globals.object.as_ptr() as u64),
                declarative_environment: crate::snapshot::CellId::from_address(globals.environment.address()),
                environment_serial: serial,
                caches: snapshot.add(&[None, Some(cache)]),
            });
        },
        |_| {},
    );
    result
}

#[test]
fn global_variables_the_snapshot_knows() {
    use crate::snapshot::CellId;
    use crate::snapshot::GlobalCacheSnapshot;
    use crate::snapshot::GlobalValueSnapshot;
    const EXITED: u64 = crate::code::JitStatus::Resume as u64;
    let mut globals = FakeGlobals::new();
    let get = Instruction::GetGlobal {
        value_feedback: 0,
        dst: r(5),
        identifier: crate::bytecode::IdentifierTableIndex(0),
        cache: 1,
    };
    let set = Instruction::SetGlobal {
        identifier: crate::bytecode::IdentifierTableIndex(0),
        src: argument(0),
        cache: 1,
    };
    let value_of = |bits: u64| GlobalValueSnapshot {
        bits,
        cell: None,
        is_plain_object: false,
        stable_shape: None,
        intrinsic: None,
        inline_executable: None,
        typed_array: None,
        has_instance: None,
    };
    let binding = |index: u32, mutable: bool, value: Option<u64>| GlobalCacheSnapshot::Binding {
        index,
        mutable,
        assigned: true,
        value: value.map(value_of),
    };
    let property = |shape: u64, offset: u32, value: u64| GlobalCacheSnapshot::Property {
        shape: CellId::from_address(shape),
        dictionary_generation: None,
        offset,
        writes_data_property: true,
        assigned: true,
        value: value_of(value),
    };

    // Initialized immutable bindings are constants, and so are mutable ones
    // that were never assigned.
    let result = run_with_global_cache(&globals, &get, &[], binding(2, false, Some(value::int32(42))), 99);
    assert_eq!((result.status, result.value), (RETURNED, value::int32(42)));
    let unassigned = GlobalCacheSnapshot::Binding {
        index: 0,
        mutable: true,
        assigned: false,
        value: Some(value_of(value::int32(43))),
    };
    let result = run_with_global_cache(&globals, &get, &[], unassigned, 99);
    assert_eq!((result.status, result.value), (RETURNED, value::int32(43)));

    // Mutable bindings are read and written where they are, unless they are
    // still uninitialized.
    let result = run_with_global_cache(&globals, &get, &[], binding(0, true, Some(value::int32(20))), 99);
    assert_eq!((result.status, result.value), (RETURNED, value::int32(20)));
    let result = run_with_global_cache(&globals, &set, &[value::TRUE], binding(0, true, None), 99);
    assert_eq!(result.status, RETURNED);
    assert_eq!(globals.environment.values[0], value::TRUE);
    let result = run_with_global_cache(&globals, &get, &[], binding(1, true, None), 99);
    assert_eq!(result.status, EXITED);
    let result = run_with_global_cache(&globals, &set, &[value::TRUE], binding(1, true, None), 99);
    assert_eq!(result.status, EXITED);
    assert_eq!(globals.environment.values[1], value::EMPTY);

    // Properties of the global object need its shape. (The code depends on
    // the global declarative environment getting no bindings.)
    let shape = globals.shape.as_ptr() as u64;
    let result = run_with_global_cache(&globals, &get, &[], property(shape, 2, value::int32(12)), 99);
    assert_eq!((result.status, result.value), (RETURNED, value::int32(12)));
    let result = run_with_global_cache(&globals, &get, &[], property(shape + 8, 2, value::int32(12)), 99);
    assert_eq!(result.status, EXITED);
    let result = run_with_global_cache(&globals, &set, &[value::NULL], property(shape, 2, value::int32(12)), 99);
    assert_eq!(result.status, RETURNED);
    assert_eq!(globals.named_properties[2], value::NULL);
    // Accessors are left to the interpreter.
    let result = run_with_global_cache(&globals, &set, &[value::NULL], property(shape, 1, value::int32(12)), 99);
    assert_eq!(result.status, EXITED);

    // Objects are speculated to stay where they are.
    let object = u64::from(value::OBJECT_TAG) << 48 | 0x1000;
    let result = run_with_global_cache(&globals, &get, &[], property(shape, 2, object), 99);
    assert_eq!(result.status, EXITED);
    globals.named_properties[2] = object;
    let result = run_with_global_cache(&globals, &get, &[], property(shape, 2, object), 99);
    assert_eq!((result.status, result.value), (RETURNED, object));
    globals.environment.values[0] = value::int32(1);
    let result = run_with_global_cache(&globals, &get, &[], binding(0, true, Some(object)), 99);
    assert_eq!(result.status, EXITED);

    // Objects in properties of a dictionary global object that were never
    // assigned are constants: the code reads neither the shape nor the
    // property.
    let unassigned = GlobalCacheSnapshot::Property {
        shape: CellId::from_address(shape + 8),
        dictionary_generation: Some(3),
        offset: 2,
        writes_data_property: true,
        assigned: false,
        value: value_of(object),
    };
    globals.named_properties[2] = value::NULL;
    let result = run_with_global_cache(&globals, &get, &[], unassigned, 99);
    assert_eq!((result.status, result.value), (RETURNED, object));

    // A variable the cache found resolves, even a binding that is still
    // uninitialized, and a property while the global object keeps its shape.
    let resolve = Instruction::ResolveGlobalBinding {
        dst: r(5),
        identifier: crate::bytecode::IdentifierTableIndex(0),
        cache: 1,
    };
    let result = run_with_global_cache(&globals, &resolve, &[], binding(1, true, None), 99);
    assert_eq!((result.status, result.value), (RETURNED, value::TRUE));
    let result = run_with_global_cache(&globals, &resolve, &[], property(shape, 2, value::int32(12)), 99);
    assert_eq!((result.status, result.value), (RETURNED, value::TRUE));
    let result = run_with_global_cache(&globals, &resolve, &[], property(shape + 8, 2, value::int32(12)), 99);
    assert_eq!(result.status, EXITED);
}

#[test]
fn instance_of_global_functions_walks_prototype_chains() {
    use crate::snapshot::CellId;
    use crate::snapshot::GlobalCacheSnapshot;
    use crate::snapshot::GlobalValueSnapshot;
    use crate::snapshot::OrdinaryHasInstanceSnapshot;
    const EXITED: u64 = crate::code::JitStatus::Resume as u64;
    // Classes of objects with the ordinary [[GetPrototypeOf]] and with
    // another one (see `class_object_methods`).
    let (ordinary_methods, exotic_methods) = (vec![0u64], vec![0x1234u64]);
    let ordinary_class = vec![0, ordinary_methods.as_ptr() as u64];
    let exotic_class = vec![0, exotic_methods.as_ptr() as u64];
    // Objects of the class whose shape has the compressed prototype (at
    // `shape_prototype`, 0), with named properties.
    struct Fake {
        object: &'static mut [u64],
        shape: &'static mut [u64],
        properties: Vec<u64>,
    }
    let fake = |class: &[u64], prototype: Option<&Fake>, properties: Vec<u64>| {
        let fake = Box::new(Fake {
            object: low_cell(&[0; 8]),
            shape: low_cell(&[prototype.map_or(0, |prototype| compressed(prototype.object))]),
            properties,
        });
        fake.object[0] = class.as_ptr() as u64;
        fake.object[6] = compressed(fake.shape);
        fake.object[7] = fake.properties.as_ptr() as u64;
        fake
    };
    let base_prototype = fake(&ordinary_class, None, Vec::new());
    let prototype = fake(&ordinary_class, Some(&base_prototype), Vec::new());
    let instance = fake(&ordinary_class, Some(&prototype), Vec::new());
    let other = fake(&ordinary_class, Some(&base_prototype), Vec::new());
    let exotic = fake(&exotic_class, Some(&prototype), Vec::new());
    let behind_exotic = fake(&ordinary_class, Some(&exotic), Vec::new());
    let mut function = fake(
        &ordinary_class,
        None,
        vec![value::int32(1), object_value(&prototype.object)],
    );
    let (function_value, function_shape) = (object_value(&function.object), function.shape.as_ptr() as u64);

    let program = assemble_without_labels(vec![
        Instruction::Enter,
        Instruction::GetGlobal {
            value_feedback: 0,
            dst: r(5),
            identifier: crate::bytecode::IdentifierTableIndex(0),
            cache: 1,
        },
        Instruction::InstanceOf {
            dst: r(6),
            lhs: argument(0),
            rhs: r(5),
        },
        Instruction::Return { value: r(6) },
    ]);
    let globals = FakeGlobals::new();
    let run = |value: u64, shape: u64| {
        let caches = [
            None,
            Some(GlobalCacheSnapshot::Binding {
                index: 2,
                mutable: false,
                assigned: false,
                value: Some(GlobalValueSnapshot {
                    bits: function_value,
                    inline_executable: None,
                    cell: None,
                    is_plain_object: false,
                    stable_shape: None,
                    intrinsic: None,
                    typed_array: None,
                    has_instance: Some(OrdinaryHasInstanceSnapshot {
                        shape: CellId::from_address(shape),
                        dictionary_generation: None,
                        prototype_chain_validity: None,
                        prototype_offset: 1,
                    }),
                }),
            }),
        ];
        let (result, _) = run_program_with_snapshot(
            &program,
            &[value],
            |snapshot| {
                snapshot.executables[0].globals = Some(crate::snapshot::GlobalsSnapshot {
                    object: CellId::from_address(globals.object.as_ptr() as u64),
                    declarative_environment: CellId::from_address(globals.environment.address()),
                    environment_serial: 99,
                    caches: snapshot.add(&caches),
                });
            },
            |_| {},
        );
        result
    };
    let returned = |value: u64, expected: u64| {
        let result = run(value, function_shape);
        assert_eq!((result.status, result.value), (RETURNED, expected), "{value:#x}");
    };
    returned(object_value(&instance.object), value::TRUE);
    returned(object_value(&prototype.object), value::FALSE);
    returned(object_value(&other.object), value::FALSE);
    returned(value::int32(1), value::FALSE);
    returned(value::NULL, value::FALSE);
    // Exotic objects in the chain before the prototype, functions with
    // other shapes, and prototypes that are no objects exit.
    assert_eq!(run(object_value(&exotic.object), function_shape).status, EXITED);
    assert_eq!(run(object_value(&behind_exotic.object), function_shape).status, EXITED);
    assert_eq!(run(object_value(&instance.object), function_shape + 8).status, EXITED);
    function.properties[1] = value::int32(2);
    assert_eq!(run(object_value(&instance.object), function_shape).status, EXITED);
}

#[test]
fn modulo_of_random_int32_values() {
    let program = assemble_returning_r5(binary_instruction(
        BinaryOp::Mod,
        OperationInput::Operand(argument(0)),
        OperationInput::Operand(argument(1)),
    ));
    let mut snapshot = crate::builder::tests::snapshot_for(&program, layout());
    set_marker_runtime(&mut snapshot);
    snapshot.executables[0].feedback.arith = snapshot.add(&[INT32_RESULTS_FEEDBACK]);
    let compiled =
        compile_for::<crate::asm::MacroAssembler>(&snapshot, &|_| true, &mut crate::scratch::Scratch::new()).unwrap();
    let mut random = crate::regalloc::tests::Random(0x1234_5678_9ABC_DEF1);
    for _ in 0..20000 {
        let pick = |random: &mut crate::regalloc::tests::Random| {
            let bits = random.next();
            match bits % 6 {
                0 => (bits >> 32) as i32,
                1 => ((bits >> 32) as i32) >> (bits % 31),
                2 => i32::MAX - (bits >> 40) as i32,
                3 => i32::MIN + (bits >> 40) as i32,
                // NB: Powers of two take a mask, and their negations (with
                //     i32::MIN among both) do not.
                4 => 1i32.wrapping_shl((bits >> 8) as u32 % 32),
                _ => -(1i32.wrapping_shl((bits >> 8) as u32 % 31)),
            }
        };
        let (lhs, rhs) = (value::int32(pick(&mut random)), value::int32(pick(&mut random)));
        let mut machine = Machine::new(layout(), &[lhs, rhs]);
        machine.vm.resize(8, 0);
        let result = machine.run(&snapshot, &compiled);
        let result = if result.status == crate::code::JitStatus::Resume as u64 {
            EXITED
        } else {
            assert_eq!(result.status, RETURNED);
            result.value
        };
        assert_eq!(
            result,
            binary(BinaryOp::Mod, lhs, rhs, INT32_RESULTS_FEEDBACK),
            "{lhs:#x} % {rhs:#x}"
        );
    }
}

#[test]
fn checks_take_the_slow_path_only_when_they_fail() {
    let object = u64::from(value::OBJECT_TAG) << 48 | 0x1000;
    let slow_paths = |instruction: Instruction<'static>, argument: u64| {
        let program = assemble_without_labels(vec![
            Instruction::Enter,
            instruction.clone(),
            Instruction::Return { value: c(1) },
        ]);
        let pc = program.offsets[1];
        let exits = |snapshot: &mut Snapshot| {
            snapshot.executables[0].exit_sites = snapshot.add(&[(pc, ExitKind::Uninitialized)]);
        };
        let (result, machine) = run_program_with_snapshot(&program, &[argument], exits, |machine| {
            // The this value register.
            machine.frame[FRAME_HEADER_WORDS + 2] = argument;
        });
        let calls = machine.vm[VM_SLOW_PUTS_WORD];
        // NB: The fake slow paths of the throwing checks throw.
        if calls != 0 && !matches!(instruction, Instruction::ResolveThisBinding) {
            assert_eq!(result.status, EXIT_INTERPRETER);
        } else {
            assert_eq!(result, returned(value::int32(10)));
        }
        calls
    };
    for (value, uninitialized, not_object, nullish) in [
        (value::EMPTY, 1, 1, 0),
        (value::int32(0), 0, 1, 0),
        (object, 0, 0, 0),
        (value::UNDEFINED, 0, 1, 1),
        (value::NULL, 0, 1, 1),
        (value::FALSE, 0, 1, 0),
    ] {
        let src = argument(0);
        assert_eq!(
            slow_paths(Instruction::ThrowIfTDZ { src }, value),
            uninitialized,
            "{value:#x}"
        );
        assert_eq!(
            slow_paths(Instruction::ThrowIfNotObject { src }, value),
            not_object,
            "{value:#x}"
        );
        assert_eq!(
            slow_paths(Instruction::ThrowIfNullish { src }, value),
            nullish,
            "{value:#x}"
        );
        assert_eq!(
            slow_paths(Instruction::ResolveThisBinding, value),
            uninitialized,
            "{value:#x}"
        );
    }

    let program = assemble_without_labels(vec![
        Instruction::Enter,
        Instruction::ThrowIfTDZ { src: argument(0) },
        Instruction::Return { value: c(1) },
    ]);
    let (result, machine) = run_program(&program, &[value::EMPTY], |_| {});
    assert_eq!(result.status, RESUME);
    assert_eq!(machine.vm[VM_SLOW_PUTS_WORD], 0);
}

#[test]
fn every_fast_path_compiles_for_both_architectures() {
    let identifier = crate::bytecode::IdentifierTableIndex(0);
    let program = assemble(|label| {
        let mut instructions = vec![Instruction::Enter];
        for op in BINARY_OPS {
            instructions.push(binary_instruction(
                op,
                OperationInput::Operand(argument(0)),
                OperationInput::Operand(argument(1)),
            ));
            instructions.push(binary_instruction(
                op,
                OperationInput::Operand(r(5)),
                OperationInput::Int32(3),
            ));
        }
        for comparison in COMPARISONS {
            instructions.push(compare_instruction(
                comparison,
                r(6),
                argument(0),
                OperationInput::Operand(r(5)),
            ));
            instructions.push(compare_instruction(comparison, r(6), r(5), OperationInput::Int32(-1)));
        }
        let (dst, src) = (r(5), argument(2));
        instructions.extend([
            Instruction::UnaryPlus {
                arith_feedback: 0,
                dst,
                src,
            },
            Instruction::UnaryMinus {
                arith_feedback: 0,
                dst,
                src,
            },
            Instruction::BitwiseNot {
                arith_feedback: 0,
                dst,
                src,
            },
            Instruction::ToInt32 {
                arith_feedback: 0,
                dst,
                value: src,
            },
            Instruction::Increment { arith_feedback: 0, dst },
            Instruction::PostfixDecrement {
                arith_feedback: 0,
                dst: r(6),
                src: dst,
            },
            Instruction::GetByValue {
                keyed_feedback: 0,
                dst,
                base: argument(0),
                property: argument(1),
                cache: 0,
            },
            Instruction::PutByValue {
                keyed_feedback: 0,
                base: argument(0),
                property: argument(1),
                src,
                kind: 0,
                cache: 0,
            },
            Instruction::GetLength {
                keyed_feedback: 0,
                dst,
                base: argument(0),
                cache: 0,
            },
            Instruction::GetBinding {
                value_feedback: 0,
                dst,
                cache: coordinate(2, 300),
            },
            Instruction::SetLexicalBinding {
                src,
                cache: coordinate(1, 2),
            },
            Instruction::GetGlobal {
                value_feedback: 0,
                dst,
                identifier,
                cache: 7,
            },
            Instruction::SetGlobal {
                identifier,
                src: dst,
                cache: 7,
            },
            Instruction::ThrowIfNullish { src },
            Instruction::ResolveThisBinding,
            Instruction::ObjectPropertyIteratorNext {
                dst_value: r(5),
                dst_done: r(6),
                receiver: argument(0),
                keys: argument(1),
                cursor: r(7),
            },
        ]);
        let end = instructions.len() + 1;
        instructions.push(compare_jump_instruction(
            Comparison::LooselyEquals,
            r(5),
            OperationInput::Operand(r(6)),
            true,
            label(end),
            label(end),
        ));
        instructions.push(Instruction::Return { value: r(5) });
        instructions
    });
    let mut snapshot = crate::builder::tests::snapshot_for(&program, layout());
    set_marker_runtime(&mut snapshot);
    let compiled =
        compile_for::<crate::asm::aarch64::MacroAssembler>(&snapshot, &|_| true, &mut crate::scratch::Scratch::new())
            .unwrap();
    let text = crate::asm::disassembler::aarch64(&compiled.code[..compiled.data_offset as usize]).join("\n");
    // NB: Float32Array stores convert to single precision.
    assert!(text.contains("fcvt s31, d"), "{text}");
    let compiled =
        compile_for::<crate::asm::x86_64::MacroAssembler>(&snapshot, &|_| true, &mut crate::scratch::Scratch::new())
            .unwrap();
    let text = crate::asm::disassembler::x86_64(&compiled.code[..compiled.data_offset as usize]).join("\n");
    assert!(text.contains("cvtsd2ss"), "{text}");
}

// Property lookup caches: executables have their caches at word 3. Entries
// are laid out like `PropertyLookupCache::Entry`.

/// An object with `properties`, of a shape with dictionary generation 5,
/// and an executable whose cache 1 has an entry for that shape. The
/// properties live in heap storage, whose word 0 is its capacity.
/// The prototypes `GetById` looks up the properties of primitives in.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct PrimitivePrototypes {
    string: Option<u64>,
    number: Option<u64>,
    boolean: Option<u64>,
}

struct FakeCachedObject {
    object: Vec<u64>,
    properties: Vec<u64>,
    shape: &'static mut [u64],
    entry: Vec<u64>,
    caches: Vec<u64>,
    /// Whether the compiled code can go straight to the VM's shared caches.
    megamorphic_in_snapshot: std::cell::Cell<bool>,
    property_key_name: u64,
    /// The entries of the VM's keyed lookup cache the code looks in, or 0.
    keyed_lookup_cache: std::cell::Cell<u64>,
    /// The entries of the VM's keyed store cache the code looks in, or 0.
    keyed_store_cache: std::cell::Cell<u64>,
}

impl FakeCachedObject {
    fn new(properties: &[u64]) -> Box<Self> {
        let mut fake = Box::new(Self {
            object: vec![0; 11],
            properties: [properties.len() as u64]
                .into_iter()
                .chain(properties.iter().copied())
                .collect(),
            shape: low_cell(&[0; 12]),
            entry: vec![0; 8],
            caches: vec![0; 2],
            megamorphic_in_snapshot: std::cell::Cell::new(false),
            property_key_name: 0,
            keyed_lookup_cache: std::cell::Cell::new(0),
            keyed_store_cache: std::cell::Cell::new(0),
        });
        fake.object[5] = 2;
        fake.object[6] = compressed(fake.shape);
        fake.object[7] = fake.properties[1..].as_ptr() as u64;
        fake.shape[10] = 5 << 32;
        fake.caches[1] = fake.entry.as_ptr() as u64;
        fake.set_entry(3, 1, true);
        fake
    }

    /// Makes the entry one of `entry_type` for property `offset`, and for
    /// the current dictionary generation of the shape.
    fn set_entry(&mut self, entry_type: u32, offset: u32, writes_data_property: bool) {
        self.entry.fill(0);
        let generation = self.shape[10] >> 32;
        self.entry[0] = u64::from(entry_type) | generation << 32;
        self.entry[1] = u64::from(offset) | u64::from(writes_data_property) << 40;
        self.entry[3] = self.shape.as_ptr() as u64;
    }

    fn value(&self) -> u64 {
        object_value(&self.object)
    }

    /// Makes the entry an `AddOwnProperty` one from the object's shape to
    /// `new_shape`, for property `offset`.
    fn set_add_entry(&mut self, new_shape: &[u64], offset: u32) {
        self.set_entry(1, offset, false);
        self.entry[2] = new_shape.as_ptr() as u64;
    }

    fn run(&self, instruction: Instruction<'static>, arguments: &[u64]) -> (JitResult, u64) {
        self.run_with_prototypes(instruction, arguments, PrimitivePrototypes::default())
    }

    fn run_with_prototypes(
        &self,
        instruction: Instruction<'static>,
        arguments: &[u64],
        prototypes: PrimitivePrototypes,
    ) -> (JitResult, u64) {
        let program = assemble_returning_r5(instruction.clone());
        let (result, machine) = run_program_with_snapshot(
            &program,
            arguments,
            |snapshot| {
                snapshot.runtime.layout.keyed_lookup_cache_entries = self.keyed_lookup_cache.get();
                snapshot.runtime.layout.keyed_store_cache_entries = self.keyed_store_cache.get();
                if self.megamorphic_in_snapshot.get() {
                    snapshot.executables[0].property_key_names = snapshot.add(&[self.property_key_name]);
                    snapshot.executables[0].property_caches = snapshot.add(&[
                        crate::snapshot::PropertyCacheSnapshot::default(),
                        crate::snapshot::PropertyCacheSnapshot {
                            kind: crate::snapshot::PropertyCacheKind::Megamorphic,
                            megamorphic_for_primitives: prototypes != PrimitivePrototypes::default(),
                            ..Default::default()
                        },
                    ]);
                }
                let executable = &mut snapshot.executables[0];
                executable.property_caches_address = self.caches.as_ptr() as u64;
                executable.string_prototype = prototypes.string.map(crate::snapshot::CellId::from_address);
                executable.number_prototype = prototypes.number.map(crate::snapshot::CellId::from_address);
                executable.boolean_prototype = prototypes.boolean.map(crate::snapshot::CellId::from_address);
            },
            |_| {},
        );
        (result, machine.vm[VM_SLOW_PUTS_WORD])
    }

    fn get(&self, base: u64) -> u64 {
        let (result, _) = self.run(
            Instruction::GetById {
                dst: r(5),
                base: argument(0),
                property: crate::bytecode::PropertyKeyTableIndex(0),
                cache: 1,
            },
            &[base],
        );
        assert_eq!(result.status, RETURNED);
        result.value
    }

    /// Puts `value`; returns how often the slow path ran.
    fn put(&self, base: u64, value: u64) -> u64 {
        let (result, slow_paths) = self.run(
            Instruction::PutById {
                base: argument(0),
                property: crate::bytecode::PropertyKeyTableIndex(0),
                src: argument(1),
                kind: 0,
                cache: 1,
            },
            &[base, value],
        );
        assert_eq!(result.status, RETURNED);
        slow_paths
    }

    fn get_length(&self) -> u64 {
        let (result, _) = self.run(
            Instruction::GetLength {
                keyed_feedback: 0,
                dst: r(5),
                base: argument(0),
                cache: 1,
            },
            &[self.value()],
        );
        assert_eq!(result.status, RETURNED);
        result.value
    }
}

#[test]
fn compiled_get_by_id_follows_changes_to_the_cache_word() {
    let mut fake = FakeCachedObject::new(&[value::int32(10), value::int32(11)]);
    let program = assemble_returning_r5(Instruction::GetById {
        dst: r(5),
        base: argument(0),
        property: crate::bytecode::PropertyKeyTableIndex(0),
        cache: 1,
    });
    let (snapshot, compiled) = compile_program(&program, |snapshot| {
        snapshot.executables[0].property_caches_address = fake.caches.as_ptr() as u64;
    });
    let get = |object: &FakeCachedObject| {
        let (result, _) = run_compiled_program(&snapshot, &compiled, &[object.value()], |_| {});
        assert_eq!(result.status, RETURNED);
        result.value
    };
    assert_eq!(get(&fake), value::int32(11));
    fake.caches[1] = 0;
    assert_eq!(get(&fake), MARKER);
    let mut replacement = fake.entry.clone();
    replacement[1] = 0; // Own property at offset 0.
    fake.caches[1] = replacement.as_ptr() as u64;
    assert_eq!(get(&fake), value::int32(10));
}

#[test]
fn gets_of_shapes_that_are_no_dictionaries_through_property_caches() {
    let mut fake = FakeCachedObject::new(&[value::int32(10), value::int32(11)]);
    fake.shape[10] = 0;
    let get_all = |fake: &FakeCachedObject| {
        let result = fake.get(fake.value());
        assert_eq!(fake.get_length(), result);
        result
    };
    fake.set_entry(3, 1, false);
    assert_eq!(get_all(&fake), value::int32(11));
    fake.set_entry(6, 0, false);
    assert_eq!(get_all(&fake), value::UNDEFINED);
    let prototype = FakeCachedObject::new(&[value::TRUE]);
    let validity = [1u64];
    fake.set_entry(5, 0, false);
    fake.entry[4] = prototype.object.as_ptr() as u64;
    fake.entry[5] = validity.as_ptr() as u64;
    assert_eq!(get_all(&fake), value::TRUE);
    // Gets have no use for the entries of puts.
    fake.set_entry(2, 1, true);
    assert_eq!(get_all(&fake), MARKER);
    std::hint::black_box(&validity);
}

#[test]
fn get_by_id_through_property_caches() {
    let accessor = u64::from(0xFFFC_u16) << 48 | 0x1000;
    let mut fake = FakeCachedObject::new(&[value::int32(10), value::int32(11), accessor]);
    assert_eq!(fake.get(fake.value()), value::int32(11));
    assert_eq!(fake.get_length(), value::int32(11));
    // Accessors are called by the slow path.
    fake.set_entry(3, 2, false);
    assert_eq!(fake.get(fake.value()), MARKER);
    assert_eq!(fake.get_length(), MARKER);
    // Missing properties are undefined. Other shapes and generations take the slow path.
    fake.set_entry(6, 0, false);
    assert_eq!(fake.get(fake.value()), value::UNDEFINED);
    fake.set_entry(3, 0, false);
    fake.entry[3] = 8;
    assert_eq!(fake.get(fake.value()), MARKER);
    assert_eq!(fake.get_length(), MARKER);
    fake.set_entry(3, 0, false);
    fake.shape[10] = 6 << 32;
    assert_eq!(fake.get(fake.value()), MARKER);
    assert_eq!(fake.get_length(), MARKER);
    fake.shape[10] = 5 << 32;
    assert_eq!(fake.get(value::int32(1)), MARKER);

    // Properties of a prototype, while its chain is valid.
    let prototype = FakeCachedObject::new(&[value::TRUE]);
    let mut validity = vec![1u64];
    fake.set_entry(5, 0, false);
    fake.entry[4] = prototype.object.as_ptr() as u64;
    fake.entry[5] = validity.as_ptr() as u64;
    assert_eq!(fake.get(fake.value()), value::TRUE);
    assert_eq!(fake.get_length(), value::TRUE);
    validity[0] = 0;
    std::hint::black_box(&validity);
    assert_eq!(fake.get(fake.value()), MARKER);

    // Values an accessor of the chain keeps on the object, while the chain
    // is valid: entries of the chain without a prototype.
    validity[0] = 1;
    std::hint::black_box(&validity);
    fake.entry[4] = 0;
    assert_eq!(fake.get(fake.value()), value::int32(10));
    validity[0] = 0;
    std::hint::black_box(&validity);
    assert_eq!(fake.get(fake.value()), MARKER);
}

/// A raw native getter's `ThrowCompletionOr<Value>`, in the return registers.
#[repr(C)]
struct FakeNativeResult {
    value: u64,
    is_error: u64,
}

const NATIVE_GETTER_RESULT: u64 = (value::UNDEFINED_TAG as u64) << 48 | 0xFEED;

#[jit_abi]
extern "C" fn fake_native_getter(_vm: u64) -> FakeNativeResult {
    FakeNativeResult {
        value: NATIVE_GETTER_RESULT,
        is_error: 0,
    }
}

#[test]
fn get_by_id_reads_direct_getter_wrappers_inline() {
    get_by_id_reads_direct_getter_wrappers_inline_from(false, false);
}

#[test]
fn get_by_id_reads_direct_getter_wrappers_of_compressed_fields_inline() {
    get_by_id_reads_direct_getter_wrappers_inline_from(true, false);
}

#[test]
fn get_by_id_reads_direct_getter_wrappers_with_a_receiver_wrapper_inline() {
    get_by_id_reads_direct_getter_wrappers_inline_from(true, true);
}

fn read_direct_getter(
    fake: &FakeCachedObject,
    getters: &[(&[u64], crate::snapshot::DirectGetter)],
    kind: crate::snapshot::PropertyCacheKind,
    exit: Option<crate::code::ExitKind>,
) -> u64 {
    instruction_result(run_direct_getter(fake, getters, kind, exit, |_| {})).0
}

fn run_direct_getter(
    fake: &FakeCachedObject,
    getters: &[(&[u64], crate::snapshot::DirectGetter)],
    kind: crate::snapshot::PropertyCacheKind,
    exit: Option<crate::code::ExitKind>,
    prepare: impl FnOnce(&mut Snapshot),
) -> (JitResult, Machine) {
    use crate::builder::tests::property_access::{add_caches, cache, own};
    use crate::snapshot::{AccessorFunctionSnapshot, CellId, NativeCallTarget, PropertyCacheEntryType};
    let program = assemble_returning_r5(Instruction::GetById {
        dst: r(5),
        base: argument(0),
        property: crate::bytecode::PropertyKeyTableIndex(0),
        cache: 1,
    });
    run_program_with_snapshot(
        &program,
        &[fake.value()],
        |snapshot| {
            prepare(snapshot);
            let mut entries = Vec::new();
            for (index, &(function, fields)) in getters.iter().enumerate() {
                let shape = if index == 0 { &*fake.shape } else { low_cell(&[0; 12]) };
                let function = CellId::from_address(function.as_ptr() as u64);
                let mut entry = own(PropertyCacheEntryType::GetOwnProperty, shape.as_ptr() as u64, 1);
                entry.holds_accessor = true;
                entry.accessor_function = Some(AccessorFunctionSnapshot {
                    function,
                    saw_different_getters: false,
                    intrinsic: None,
                    inline_executable: None,
                    native: Some(NativeCallTarget {
                        function,
                        realm: CellId::from_address(crate::builder::tests::inlining::REALM),
                        entry: core::num::NonZeroU64::new(fake_native_getter as *const () as u64),
                        direct_getter: Some(crate::test_zone().alloc(fields)),
                        host_member: None,
                    }),
                    direct_call: crate::snapshot::List::empty(),
                });
                entries.push(entry);
            }
            let mut lookup = cache(entries);
            lookup.kind = kind;
            if let Some(exit) = exit {
                snapshot.executables[0].exit_sites = snapshot.add(&[(program.offsets[1], exit)]);
            }
            snapshot.executables[0].property_caches_address = fake.caches.as_ptr() as u64;
            snapshot.executables[0].property_caches = add_caches(snapshot, &[cache(Vec::new()), lookup]);
        },
        |_| {},
    )
}

#[test]
fn direct_getters_check_the_receiver_even_when_the_lookup_is_megamorphic() {
    use crate::snapshot::{
        ClassIdRange, DirectGetter, DirectGetterClass, DirectGetterField, FieldKind, PropertyCacheKind,
    };
    let function = low_cell(&[0; 4]);
    let mut accessor = [0, compressed(function)];
    let accessor_value = u64::from(value::ACCESSOR_TAG) << 48 | accessor.as_ptr() as u64;
    let mut fake = FakeCachedObject::new(&[value::int32(10), accessor_value]);
    let mut implementation = [0_u16, 0xffff, 0, 0];
    fake.object[1] = u64::from(FLAG_IS_PLATFORM_OBJECT);
    fake.object[10] = implementation.as_ptr() as u64;
    let fields = DirectGetter {
        wrapper_implementation: 80,
        class: DirectGetterClass {
            ids: ClassIdRange {
                offset: 0,
                first: 3,
                last: 5,
            },
            ..Default::default()
        },
        field: DirectGetterField::immutable(2, FieldKind::Uint16),
        wrappers: Default::default(),
        receiver_wrapper: None,
    };
    let get = |fake: &FakeCachedObject, kind| read_direct_getter(fake, &[(function, fields)], kind, None);
    for (kind, fallback) in [
        (PropertyCacheKind::Monomorphic, EXITED),
        (PropertyCacheKind::Megamorphic, MARKER),
    ] {
        if kind == PropertyCacheKind::Megamorphic {
            fake.caches[1] = fake.entry.as_ptr() as u64 | 2;
        }
        for id in 2..=6 {
            implementation[0] = id;
            assert_eq!(
                get(&fake, kind),
                if (3..=5).contains(&id) {
                    value::int32(65535)
                } else {
                    fallback
                }
            );
        }
        implementation[0] = 4;
        let getter = accessor[1];
        accessor[1] = 0;
        assert_eq!(get(&fake, kind), fallback);
        accessor[1] = getter;
        fake.object[1] = 0;
        assert_eq!(get(&fake, kind), fallback);
        fake.object[1] = u64::from(FLAG_IS_PLATFORM_OBJECT);
    }

    // Check the original receiver even when the VM cache has the getter on a prototype.
    const NAME: u64 = 0x5001;
    fake.caches[1] = 0;
    let prototype = FakeCachedObject::new(&[accessor_value]);
    let validity = [1u64];
    let shape = fake.shape.as_ptr() as u64;
    let layout = fake_object_layout();
    let mut entries = vec![[0u64; 8]; keyed_property_cache::ENTRY_COUNT];
    let [index, _] = keyed_property_cache::indices(shape, NAME);
    entries[index][..7].copy_from_slice(&[
        // With the receiver's dictionary generation.
        u64::from(layout.property_lookup_cache_entry_type_get_property_in_prototype_chain) | 5 << 32,
        0,
        0,
        shape,
        prototype.object.as_ptr() as u64,
        validity.as_ptr() as u64,
        NAME,
    ]);
    let (result, _) = run_direct_getter(
        &fake,
        &[(function, fields)],
        PropertyCacheKind::Megamorphic,
        None,
        |snapshot| {
            snapshot.runtime.layout.keyed_lookup_cache_entries = entries.as_ptr() as u64;
            snapshot.executables[0].property_key_names = snapshot.add(&[NAME]);
        },
    );
    assert_eq!(result.status, RETURNED);
    assert_eq!(result.value, value::int32(65535));
    std::hint::black_box((&accessor, &implementation, &entries));
}

#[test]
fn property_cache_uses_the_field_of_the_matching_getter() {
    use crate::snapshot::{
        ClassIdRange, DirectGetter, DirectGetterClass, DirectGetterField, FieldKind, PropertyCacheKind,
    };
    let first = low_cell(&[0; 4]);
    let second = low_cell(&[0; 4]);
    let mut accessor = [0, compressed(first)];
    let accessor_value = u64::from(value::ACCESSOR_TAG) << 48 | accessor.as_ptr() as u64;
    let mut fake = FakeCachedObject::new(&[value::int32(10), accessor_value]);
    let implementation = [1_u16, 23, 45, 0];
    fake.object[1] = u64::from(FLAG_IS_PLATFORM_OBJECT);
    fake.object[10] = implementation.as_ptr() as u64;
    let field = |offset| DirectGetter {
        wrapper_implementation: 80,
        class: DirectGetterClass {
            ids: ClassIdRange {
                offset: 0,
                first: 1,
                last: 1,
            },
            ..Default::default()
        },
        field: DirectGetterField::new(offset, FieldKind::Uint16),
        wrappers: Default::default(),
        receiver_wrapper: None,
    };
    let read = || {
        read_direct_getter(
            &fake,
            &[(first, field(2)), (second, field(4))],
            PropertyCacheKind::Polymorphic,
            None,
        )
    };
    assert_eq!(read(), value::int32(23));
    accessor[1] = compressed(second);
    assert_eq!(read(), value::int32(45));
    accessor[1] = 0;
    assert_eq!(read(), MARKER);
    std::hint::black_box((&accessor, &implementation));
}

#[test]
fn direct_indexed_getters_check_the_class_bounds_and_cache() {
    use libjs_abi::direct_getter::{DirectIndexedGetter, FixedIndexedStorage};

    static GENERATION: u64 = 1 << 32;
    let getter = DirectIndexedGetter {
        classes: &[0x1234, 0x5678],
        wrapper_implementation: 80,
        main_world_wrapper: 0,
        item_wrappers: Default::default(),
        generation: 8,
        current_generation: core::ptr::from_ref(&GENERATION) as u64,
        fixed: Some(FixedIndexedStorage { flags: 17, mask: 8 }),
        length: 20,
        items: 32,
        items_length: -8,
        cached_item: 40,
        cached_index: 44,
    };
    let program = assemble_returning_r5(get_element_of_argument(0));

    for fallback in [EXITED, MARKER] {
        let (snapshot, compiled) = compile_program(&program, |snapshot| {
            snapshot.runtime.direct_indexed_getter = Some(crate::test_zone().alloc(getter));
            snapshot.executables[0].feedback.keyed = snapshot.add(&[KeyedFeedbackSnapshot {
                bits: keyed_feedback_bits::INT32_INDEX | keyed_feedback_bits::DIRECT_INDEXED_GETTER,
            }]);
            if fallback == MARKER {
                snapshot.executables[0].exit_sites =
                    snapshot.add(&[(program.offsets[1], crate::code::ExitKind::SlowPath)]);
            }
        });
        let mut object = [0u64; 11];
        let result = [0u64; 2];
        let mut result_weak = [result.as_ptr() as u64];
        let target = low_cell(&[result_weak.as_ptr() as u64]);
        // The length of the items in a word before them, and the items
        let items = [2, 0, 0, compressed(target) as u32];
        let mut implementation = [
            object.as_ptr() as u64,
            GENERATION,
            2 << 32,
            0,
            items[2..].as_ptr() as u64,
            0, // A single cached entry and its index
        ];
        object[1] = u64::from(FLAG_IS_PLATFORM_OBJECT);
        object[9] = getter.classes[0];
        object[10] = implementation.as_mut_ptr() as u64;
        let read = |object: &[u64], index| {
            let arguments = [object_value(object), value::int32(index)];
            instruction_result(run_compiled_program(&snapshot, &compiled, &arguments, |_| {})).0
        };
        assert_eq!(read(&object, 1), object_value(&result));
        for index in [-1, 0, 2, i32::MAX] {
            assert_eq!(read(&object, index), fallback);
        }
        object[9] = getter.classes[1];
        assert_eq!(read(&object, 1), object_value(&result));
        object[9] += 1;
        assert_eq!(read(&object, 1), fallback);
        object[9] -= 1;
        implementation[1] = 0;
        assert_eq!(read(&object, 1), fallback);
        implementation[2] |= 8 << 8;
        assert_eq!(read(&object, 1), object_value(&result));
        assert_eq!(read(&object, 2), fallback);
        implementation[0] = 0;
        assert_eq!(read(&object, 1), fallback);
        implementation[0] = object.as_ptr() as u64;
        result_weak[0] = 0;
        assert_eq!(read(&object, 1), fallback);

        // Only the length of the items themselves bounds the reads of them, whatever length the implementation has.
        result_weak[0] = result.as_ptr() as u64;
        implementation[1] = GENERATION;
        for length in [0, 1, 3, u32::MAX] {
            implementation[2] = u64::from(length) << 32;
            assert_eq!(read(&object, 1), object_value(&result));
            assert_eq!(read(&object, 2), fallback);
        }

        // A list with no cached items needs the ordinary getter.
        implementation[2] = 2 << 32;
        implementation[4] = 0;
        assert_eq!(read(&object, 1), fallback);
        implementation[5] = compressed(target) | (1 << 32);
        assert_eq!(read(&object, 1), object_value(&result));
        assert_eq!(read(&object, 0), fallback);
        assert_eq!(implementation[5], compressed(target) | (1 << 32));
        implementation[1] = 0;
        assert_eq!(read(&object, 1), fallback);
        std::hint::black_box((&object, &implementation, &items, &result_weak));
    }
}

#[test]
fn cached_direct_getters_need_a_current_value_or_a_fixed_field() {
    use crate::snapshot::{DirectGetter, DirectGetterClass, DirectGetterField, FieldKind, PropertyCacheKind};
    use libjs_abi::direct_getter::{DirectIndexedGetter, FixedIndexedStorage};

    #[repr(C)]
    struct Implementation {
        generation: u64,
        length: u32,
        flags: u8,
    }

    let function = low_cell(&[0; 4]);
    let accessor = [0, compressed(function)];
    let accessor_value = u64::from(value::ACCESSOR_TAG) << 48 | accessor.as_ptr() as u64;
    let mut fake = FakeCachedObject::new(&[value::int32(10), accessor_value]);
    fake.object[1] = u64::from(FLAG_IS_PLATFORM_OBJECT);
    let generation = 1_u64 << 32;
    let mut implementation = Implementation {
        generation,
        length: 21,
        flags: 0,
    };
    fake.object[10] = core::ptr::from_ref(&implementation) as u64;
    let fixed = Some(FixedIndexedStorage { flags: 12, mask: 8 });
    fake.object[9] = 0x1234;
    let read = |fixed| {
        let storage = DirectIndexedGetter {
            classes: &[0x1234],
            wrapper_implementation: 80,
            main_world_wrapper: 0,
            item_wrappers: Default::default(),
            generation: 0,
            current_generation: core::ptr::from_ref(&generation) as u64,
            fixed,
            length: 8,
            items: 0,
            items_length: 0,
            cached_item: 0,
            cached_index: 0,
        };
        let fields = DirectGetter {
            wrapper_implementation: 80,
            class: DirectGetterClass {
                host: storage.classes[0],
                subclasses: true,
                ..Default::default()
            },
            field: DirectGetterField::new(8, FieldKind::IndexedLength),
            wrappers: Default::default(),
            receiver_wrapper: None,
        };
        instruction_result(run_direct_getter(
            &fake,
            &[(function, fields)],
            PropertyCacheKind::Monomorphic,
            None,
            |snapshot| snapshot.runtime.direct_indexed_getter = Some(crate::test_zone().alloc(storage)),
        ))
        .0
    };
    assert_eq!(read(fixed), value::int32(21));
    implementation.generation = 0;
    assert_eq!(read(fixed), EXITED);
    implementation.flags = 8;
    assert_eq!(read(fixed), value::int32(21));
    assert_eq!(read(None), EXITED);
    implementation.generation = generation;
    implementation.length = u32::MAX;
    assert_eq!(read(None), EXITED);
    std::hint::black_box((&accessor, &implementation, &generation));
}

#[test]
fn floating_point_getters_box_numbers_just_like_arithmetic() {
    use crate::snapshot::{DirectGetter, DirectGetterField, FieldKind, PropertyCacheKind};
    let function = low_cell(&[0; 4]);
    let accessor = [0, compressed(function)];
    let accessor_value = u64::from(value::ACCESSOR_TAG) << 48 | accessor.as_ptr() as u64;
    let mut fake = FakeCachedObject::new(&[value::int32(10), accessor_value]);
    fake.object[1] = u64::from(FLAG_IS_PLATFORM_OBJECT);
    fake.object[9] = 0x1234;
    for (value, bits, expected) in [
        (FieldKind::Float32, u64::from(0.75f32.to_bits()), 0.75f64.to_bits()),
        (FieldKind::Float64, 42.0f64.to_bits(), value::int32(42)),
        (FieldKind::Float64, NEGATIVE_ZERO, NEGATIVE_ZERO),
        (FieldKind::Float64, f64::INFINITY.to_bits(), f64::INFINITY.to_bits()),
        (FieldKind::Float64, u64::MAX, CANONICAL_NAN),
    ] {
        let fields = DirectGetter {
            wrapper_implementation: 80,
            class: crate::snapshot::DirectGetterClass {
                host: 0x1234,
                ..Default::default()
            },
            field: DirectGetterField::new(0, value),
            wrappers: Default::default(),
            receiver_wrapper: None,
        };
        fake.object[10] = core::ptr::from_ref(&bits) as u64;
        // Exercise both an unboxed load and the tagged result of the accessor call's inline path.
        for exit in [None, Some(crate::code::ExitKind::SlowPath)] {
            assert_eq!(
                read_direct_getter(&fake, &[(function, fields)], PropertyCacheKind::Monomorphic, exit),
                expected
            );
        }
        std::hint::black_box(&bits);
    }
    std::hint::black_box(&accessor);
}

#[test]
fn direct_getters_check_the_host_class_and_unsigned_range() {
    use crate::snapshot::{DirectGetter, DirectGetterClass, DirectGetterField, FieldKind, PropertyCacheKind};
    let function = low_cell(&[0; 4]);
    let accessor = [0, compressed(function)];
    let accessor_value = u64::from(value::ACCESSOR_TAG) << 48 | accessor.as_ptr() as u64;
    let mut fake = FakeCachedObject::new(&[value::int32(10), accessor_value]);
    let parent_class = [0_u64];
    let host_class = [parent_class.as_ptr() as u64];
    let mut implementation = [0_u32];
    fake.object[1] = u64::from(FLAG_IS_PLATFORM_OBJECT);
    fake.object[9] = host_class.as_ptr() as u64;
    fake.object[10] = implementation.as_ptr() as u64;
    let read = |class: &[u64], subclasses: bool, field, exit| {
        let fields = DirectGetter {
            wrapper_implementation: 80,
            class: DirectGetterClass {
                host: class.as_ptr() as u64,
                subclasses,
                ..Default::default()
            },
            field,
            wrappers: Default::default(),
            receiver_wrapper: None,
        };
        read_direct_getter(&fake, &[(function, fields)], PropertyCacheKind::Monomorphic, exit)
    };
    implementation[0] = u32::from_ne_bytes([0x84, 0, 0, 0]);
    assert_eq!(
        read(&host_class, false, DirectGetterField::flag(0, 4), None),
        value::TRUE
    );
    assert_eq!(
        read(&host_class, false, DirectGetterField::flag(0, 2), None),
        value::FALSE
    );
    assert_eq!(
        read(&parent_class, false, DirectGetterField::new(0, FieldKind::Uint8), None),
        EXITED
    );
    assert_eq!(
        read(&parent_class, true, DirectGetterField::new(0, FieldKind::Uint8), None),
        value::int32(0x84)
    );
    assert_eq!(
        read(&[1], true, DirectGetterField::new(0, FieldKind::Uint8), None),
        EXITED
    );
    implementation[0] = u32::MAX;
    assert_eq!(
        read(&host_class, false, DirectGetterField::new(0, FieldKind::Int16), None),
        value::int32(-1)
    );
    implementation[0] = i32::MIN as u32;
    assert_eq!(
        read(&host_class, false, DirectGetterField::new(0, FieldKind::Int32), None),
        value::int32(i32::MIN)
    );
    implementation[0] = i32::MAX as u32;
    assert_eq!(
        read(&host_class, false, DirectGetterField::new(0, FieldKind::Uint32), None),
        value::int32(i32::MAX)
    );
    implementation[0] += 1;
    assert_eq!(
        read(&host_class, false, DirectGetterField::new(0, FieldKind::Uint32), None),
        EXITED
    );
    assert_eq!(
        read(
            &host_class,
            false,
            DirectGetterField::new(0, FieldKind::Uint32),
            Some(crate::code::ExitKind::SlowPath)
        ),
        NATIVE_GETTER_RESULT,
    );
    std::hint::black_box((&accessor, &implementation, &parent_class, &host_class));
}

fn get_by_id_reads_direct_getter_wrappers_inline_from(compressed_field: bool, receiver_wrapper: bool) {
    use crate::snapshot::{DirectGetter, DirectGetterField, FieldKind, PropertyCacheKind, WrapperOffsets};

    // A wrapper whose implementation is in its word 10, with an accessor
    // property 1 whose getter reads the implementation's word 2 (or, as a
    // compressed pointer, the high half of it), and the main world wrapper
    // of that through the implementation's word 1 and the weak reference's
    // word 1. With `receiver_wrapper`, the wrapper's own implementation holds
    // it in word 1 directly.
    let function = low_cell(&[0; 4]);
    let mut accessor = vec![0u64; 3];
    accessor[1] = compressed(function);
    let accessor_value = u64::from(0xFFFC_u16) << 48 | accessor.as_ptr() as u64;
    let mut fake = FakeCachedObject::new(&[value::int32(10), accessor_value]);
    let mut result = vec![0u64; 2];
    let mut result_weak = vec![0, result.as_ptr() as u64];
    let result_implementation = low_cell(&[0, result_weak.as_ptr() as u64, 0]);
    let result_implementation_field = if compressed_field {
        compressed(result_implementation) << 32
    } else {
        result_implementation.as_ptr() as u64
    };
    let mut weak = vec![0, fake.object.as_ptr() as u64];
    let wrapper_field = if receiver_wrapper {
        fake.object.as_ptr() as u64
    } else {
        weak.as_ptr() as u64
    };
    let mut implementation = vec![0, wrapper_field, result_implementation_field];
    fake.object[1] = u64::from(FLAG_IS_PLATFORM_OBJECT);
    fake.object[9] = 0x1234;
    fake.object[10] = implementation.as_ptr() as u64;
    let fields = DirectGetter {
        wrapper_implementation: 80,
        class: crate::snapshot::DirectGetterClass {
            host: 0x1234,
            ..Default::default()
        },
        field: if compressed_field {
            DirectGetterField::new(20, FieldKind::CompressedPointer)
        } else {
            DirectGetterField::new(16, FieldKind::Pointer)
        },
        wrappers: WrapperOffsets {
            main_world_wrapper: 8,
            weak_impl_value: 8,
        },
        receiver_wrapper: receiver_wrapper.then_some(8),
    };
    let get = |fake: &FakeCachedObject, exit| {
        read_direct_getter(fake, &[(function, fields)], PropertyCacheKind::Monomorphic, exit)
    };
    let check = |fake: &FakeCachedObject, expected| {
        assert_eq!(get(fake, None), expected);
        assert_eq!(
            get(fake, Some(crate::code::ExitKind::SlowPath)),
            if expected == EXITED {
                NATIVE_GETTER_RESULT
            } else {
                expected
            }
        );
    };
    check(&fake, object_value(&result));
    implementation[2] = 0;
    check(&fake, value::NULL);
    implementation[2] = result_implementation_field;

    // The load exits (and the recompiled code calls the getter) for a
    // global object (which the getter returns as its window
    // proxy), an implementation without a main world wrapper, a receiver
    // that is not its implementation's main world wrapper, and an object
    // that is no platform object.
    result[1] = u64::from(FLAG_IS_GLOBAL_OBJECT);
    check(&fake, EXITED);
    result[1] = 0;
    result_weak[1] = 0;
    check(&fake, EXITED);
    result_weak[1] = result.as_ptr() as u64;
    if receiver_wrapper {
        implementation[1] = 0x8000;
    } else {
        weak[1] = 0x8000;
    }
    check(&fake, EXITED);
    implementation[1] = wrapper_field;
    weak[1] = fake.object.as_ptr() as u64;
    fake.object[1] = 0;
    check(&fake, EXITED);
    std::hint::black_box((&function, &accessor, &result, &result_weak, &weak, &implementation));
}

/// The VM words where `fake_native_setter()` puts the `this` value and the
/// argument it was called with.
const VM_NATIVE_SETTER_CALL_WORDS: usize = 10;

#[jit_abi]
extern "C" fn fake_native_setter(vm: *mut u64) -> FakeNativeResult {
    // SAFETY: The VM's word 0 is the running frame, the setter's own, and the
    // fake VM has room for the words the call is recorded in.
    unsafe {
        let frame = *vm as *const u64;
        *vm.add(VM_NATIVE_SETTER_CALL_WORDS) = *frame.add(15);
        *vm.add(VM_NATIVE_SETTER_CALL_WORDS + 1) = *frame.add(FRAME_HEADER_WORDS);
    }
    FakeNativeResult {
        value: value::UNDEFINED,
        is_error: 0,
    }
}

#[test]
fn put_by_id_calls_native_setters_of_prototypes() {
    use crate::builder::tests::property_access::{add_caches, cache, own};
    use crate::snapshot::{AccessorFunctionSnapshot, CellId, NativeCallTarget, PropertyCacheEntryType};
    // A prototype whose property 0 is an accessor with a native setter.
    let function = low_cell(&[0; 4]);
    let mut accessor = vec![0u64; 3];
    accessor[2] = compressed(function);
    let accessor_value = u64::from(0xFFFC_u16) << 48 | accessor.as_ptr() as u64;
    let prototype = FakeCachedObject::new(&[accessor_value]);
    let validity = vec![1u64];
    let fake = FakeCachedObject::new(&[value::int32(10)]);
    let target = NativeCallTarget {
        function: CellId::from_address(function.as_ptr() as u64),
        realm: CellId::from_address(crate::builder::tests::inlining::REALM),
        entry: core::num::NonZeroU64::new(fake_native_setter as *const () as u64),
        direct_getter: None,
        host_member: None,
    };
    let mut entry = own(
        PropertyCacheEntryType::ChangePropertyInPrototypeChain,
        fake.shape.as_ptr() as u64,
        0,
    );
    entry.prototype = Some(CellId::from_address(prototype.object.as_ptr() as u64));
    entry.prototype_chain_validity = Some(CellId::from_address(validity.as_ptr() as u64));
    entry.prototype_chain_valid = true;
    entry.holds_accessor = true;
    entry.accessor_function = Some(AccessorFunctionSnapshot {
        function: target.function,
        saw_different_getters: false,
        intrinsic: None,
        inline_executable: None,
        native: Some(target),
        direct_call: crate::snapshot::List::empty(),
    });
    let program = assemble_without_labels(vec![
        Instruction::Enter,
        Instruction::PutById {
            base: argument(0),
            property: crate::bytecode::PropertyKeyTableIndex(0),
            src: argument(1),
            kind: 0,
            cache: 1,
        },
        Instruction::Return { value: c(0) },
    ]);
    let (result, machine) = run_program_with_snapshot(
        &program,
        &[fake.value(), value::int32(42)],
        |snapshot| {
            snapshot.executables[0].property_caches_address = fake.caches.as_ptr() as u64;
            snapshot.executables[0].property_caches = add_caches(snapshot, &[cache(Vec::new()), cache(vec![entry])]);
        },
        |_| {},
    );
    assert_eq!(result.status, RETURNED);
    assert_eq!(machine.vm[VM_SLOW_PUTS_WORD], 0);
    assert_eq!(
        machine.vm[VM_NATIVE_SETTER_CALL_WORDS..VM_NATIVE_SETTER_CALL_WORDS + 2],
        [fake.value(), value::int32(42)]
    );
    std::hint::black_box((&function, &accessor, &validity));
}

#[test]
fn put_by_id_adds_properties_through_property_caches() {
    let mut fake = FakeCachedObject::new(&[value::int32(10), value::int32(11), value::EMPTY]);
    let old_shape = compressed(fake.shape);
    // A shape with three properties, and dictionary generation 5.
    let new_shape = low_cell(&[0; 12]);
    new_shape[10] = 3 | 5 << 32;
    let new_shape_word = compressed(new_shape);
    fake.set_add_entry(new_shape, 2);
    let add = |fake: &mut FakeCachedObject, flags: u16| {
        fake.object[1] = u64::from(flags);
        fake.object[6] = old_shape;
        let slow_paths = fake.put(fake.value(), value::TRUE);
        assert_eq!(fake.object[6] == new_shape_word, slow_paths == 0);
        slow_paths
    };
    assert_eq!(add(&mut fake, FLAG_IS_EXTENSIBLE), 0);
    assert_eq!(fake.properties[3], value::TRUE);
    // Objects that may interfere with indexed accesses, require slow
    // additions or have a magical length are left to the probe.
    for flags in [
        FLAG_IS_EXTENSIBLE | FLAG_MAY_INTERFERE,
        FLAG_IS_EXTENSIBLE | FLAG_REQUIRES_SLOW_ADD_OWN_PROPERTY,
        FLAG_IS_EXTENSIBLE | FLAG_HAS_MAGICAL_LENGTH,
    ] {
        assert_eq!(add(&mut fake, flags), 1);
    }
    // So are other shapes, generations, invalid prototype chains, missing
    // new shapes, and objects whose storage would have to grow.
    fake.entry[3] = 8;
    assert_eq!(add(&mut fake, FLAG_IS_EXTENSIBLE), 1);
    fake.set_add_entry(&new_shape, 2);
    fake.entry[0] = 1 | 6 << 32;
    assert_eq!(add(&mut fake, FLAG_IS_EXTENSIBLE), 1);
    fake.set_add_entry(&new_shape, 2);
    let mut validity = vec![0u64];
    fake.entry[5] = validity.as_ptr() as u64;
    assert_eq!(add(&mut fake, FLAG_IS_EXTENSIBLE), 1);
    validity[0] = 1;
    std::hint::black_box(&validity);
    assert_eq!(add(&mut fake, FLAG_IS_EXTENSIBLE), 0);
    fake.entry[5] = 0;
    fake.entry[2] = 0;
    assert_eq!(add(&mut fake, FLAG_IS_EXTENSIBLE), 1);
    fake.set_add_entry(&new_shape, 2);
    fake.properties[0] = 2;
    assert_eq!(add(&mut fake, FLAG_IS_EXTENSIBLE), 1);

    // Objects with their properties in inline storage, which holds as many
    // as their size class has room for.
    fake.object[7] = fake.object[8..].as_ptr() as u64;
    new_shape[10] = 2 | 5 << 32;
    fake.set_add_entry(&new_shape, 1);
    assert_eq!(add(&mut fake, FLAG_IS_EXTENSIBLE), 0);
    assert_eq!(fake.object[9], value::TRUE);
    new_shape[10] = 3 | 5 << 32;
    fake.set_add_entry(&new_shape, 2);
    assert_eq!(add(&mut fake, FLAG_IS_EXTENSIBLE), 1);
    fake.object[5] = 3;
    assert_eq!(add(&mut fake, FLAG_IS_EXTENSIBLE), 0);
    assert_eq!(fake.object[10], value::TRUE);
}

#[test]
fn local_probes_follow_the_tier_of_the_cache() {
    let mut fake = FakeCachedObject::new(&[value::int32(10), value::int32(11)]);
    // Only the fourth entry of the polymorphic cache matches.
    let mut entries = [[0u64; 8]; 4];
    entries[3].copy_from_slice(&fake.entry);
    fake.caches[1] = entries.as_ptr() as u64 | 1;
    assert_eq!(fake.get(fake.value()), value::int32(11));
    assert_eq!(fake.get_length(), value::int32(11));

    // After a named site goes megamorphic an existing local probe can still use the
    // most recent entry but must never read past it.
    fake.caches[1] = entries.as_ptr() as u64 | 2;
    assert_eq!(fake.get(fake.value()), MARKER);
    entries.swap(0, 3);
    assert_eq!(fake.get(fake.value()), value::int32(11));
    entries[0][0] = 3 | 6 << 32;
    assert_eq!(fake.get(fake.value()), MARKER);
    std::hint::black_box(&entries);
}

/// A fake string whose storage word, at `primitive_string_storage`, is
/// `identity`.
struct FakeKeyString(Box<[u64; 4]>);

impl FakeKeyString {
    fn new(identity: u64) -> Self {
        Self(Box::new([0, 0, 0, identity]))
    }

    fn value(&self) -> u64 {
        u64::from(STRING_TAG) << 48 | self.0.as_ptr() as u64
    }
}

/// Fake string memory for character reads: the storage word at
/// `primitive_string_storage` (24) and the deferred kind bits of byte 9.
fn fake_string_with_storage(storage: u64, deferred: bool) -> u64 {
    let memory: &'static mut [u64; 4] = Box::leak(Box::new([0, if deferred { 0b10 << 8 } else { 0 }, 0, storage]));
    u64::from(STRING_TAG) << 48 | memory.as_ptr() as u64
}

/// Fake `Utf16StringData` with `units` as ASCII bytes, or as UTF-16 code
/// units if `wide`, after the 24 byte header.
fn fake_string_data(units: &[u16], wide: bool) -> u64 {
    let mut words = vec![0u64; 3 + units.len().div_ceil(2)];
    words[0] = (units.len() as u64) << 32;
    words[2] = u64::from(wide);
    let bytes = words[3..].as_mut_ptr() as *mut u8;
    for (index, unit) in units.iter().enumerate() {
        // SAFETY: The words after the header have room for two bytes per unit.
        unsafe {
            if wide {
                (bytes as *mut u16).add(index).write_unaligned(*unit);
            } else {
                bytes.add(index).write(*unit as u8);
            }
        }
    }
    Box::leak(words.into_boxed_slice()).as_ptr() as u64
}

#[test]
fn get_by_value_of_string_characters() {
    // Fake strings of the Latin-1 characters, at their cell addresses.
    let characters: &'static [u64; 256] = Box::leak(Box::new(core::array::from_fn(|character| {
        0x10_0000 + 64 * character as u64
    })));
    let get = |base: u64, index: u64| {
        let program = assemble_returning_r5(get_element_of_argument(0));
        let (result, _) = run_program_with_snapshot(
            &program,
            &[base, index],
            |snapshot| snapshot.runtime.layout.single_latin1_character_strings = characters.as_ptr() as u64,
            |_| {},
        );
        assert_eq!(result.status, RETURNED);
        result.value
    };
    let character = |character: u8| u64::from(STRING_TAG) << 48 | (0x10_0000 + 64 * u64::from(character));

    // A short string: the byte count and flag, then the bytes.
    let short = with_length(
        fake_string_with_storage(u64::from_le_bytes([3 << 2 | 1, b'a', b'b', b'c', 0, 0, 0, 0]), false),
        3,
    );
    assert_eq!(get(short, value::int32(0)), character(b'a'));
    assert_eq!(get(short, value::int32(2)), character(b'c'));
    assert_eq!(get(short, value::int32(3)), MARKER);
    assert_eq!(get(short, value::int32(-1)), MARKER);
    // Inline Latin-1 and UTF-16 both start at byte 32 in the test layout.
    let inline = |kind: u64, contents: u64| {
        let memory = Box::leak(Box::new([0, kind << 8, 2, 0, contents]));
        u64::from(STRING_TAG) << 48 | memory.as_ptr() as u64
    };
    assert_eq!(get(inline(0b1000, 0x6241), value::int32(1)), character(b'b'));
    assert_eq!(get(inline(0b1010, 0xe941), value::int32(1)), character(0xe9));
    assert_eq!(get(inline(0b1100, 0x00ff_abcd), value::int32(1)), character(0xff));
    assert_eq!(get(inline(0b1100, 0x00ff_abcd), value::int32(0)), MARKER);
    assert_eq!(get(inline(0b1100, 0x00ff_abcd), value::int32(2)), MARKER);
    // Long strings with ASCII and UTF-16 storage.
    let units: Vec<u16> = "hello world".encode_utf16().collect();
    let ascii = with_length(
        fake_string_with_storage(fake_string_data(&units, false), false),
        units.len() as u32,
    );
    assert_eq!(get(ascii, value::int32(4)), character(b'o'));
    assert_eq!(get(ascii, value::int32(10)), character(b'd'));
    assert_eq!(get(ascii, value::int32(11)), MARKER);
    let units: Vec<u16> = "x\u{e9}y".encode_utf16().collect();
    let wide = with_length(
        fake_string_with_storage(fake_string_data(&units, true), false),
        units.len() as u32,
    );
    assert_eq!(get(wide, value::int32(0)), character(b'x'));
    assert_eq!(get(wide, value::int32(2)), character(b'y'));
    assert_eq!(get(wide, value::int32(1)), character(0xe9));
    // Characters beyond Latin-1 take the slow path.
    let boundary = with_length(
        fake_string_with_storage(fake_string_data(&[0xff, 0x100], true), false),
        2,
    );
    assert_eq!(get(boundary, value::int32(0)), character(0xff));
    assert_eq!(get(boundary, value::int32(1)), MARKER);
    // Static strings have their data in the table of static strings, at the offset above their tag byte. Without the
    // table, they take the slow path.
    let units: Vec<u16> = "blockquote".encode_utf16().collect();
    let table = fake_string_data(&units, false) - 3 * 8;
    let static_string = with_length(fake_string_with_storage(3 << 8 | 0x81, false), units.len() as u32);
    let get_static = |index: u64, table: u64| {
        let program = assemble_returning_r5(get_element_of_argument(0));
        let (result, _) = run_program_with_snapshot(
            &program,
            &[static_string, index],
            |snapshot| {
                snapshot.runtime.layout.single_latin1_character_strings = characters.as_ptr() as u64;
                snapshot.runtime.layout.utf16_static_string_data = table;
            },
            |_| {},
        );
        assert_eq!(result.status, RETURNED);
        result.value
    };
    assert_eq!(get_static(value::int32(0), table), character(b'b'));
    assert_eq!(get_static(value::int32(9), table), character(b'e'));
    assert_eq!(get_static(value::int32(10), table), MARKER);
    assert_eq!(get_static(value::int32(0), 0), MARKER);
    // So do strings without storage, deferred ones, and other keys.
    assert_eq!(
        get(with_length(fake_string_with_storage(0, false), 1), value::int32(0)),
        MARKER
    );
    assert_eq!(
        get(
            with_length(
                fake_string_with_storage(fake_string_data(&units, false), true),
                units.len() as u32
            ),
            value::int32(0)
        ),
        MARKER
    );
    assert_eq!(get(ascii, 1.0f64.to_bits()), MARKER);
    assert_eq!(get(value::int32(5), value::int32(0)), MARKER);
}

/// A `Call` of the callee in `argument(0)` with `this_value` and
/// `arguments`, into `r(5)`.
fn builtin_call(this_value: Operand, arguments: Vec<Operand>) -> Instruction<'static> {
    Instruction::Call {
        call_feedback: 0,
        dst: r(5),
        callee: argument(0),
        this_value,
        argument_count: arguments.len() as u32,
        arguments: crate::test_zone().alloc_slice_copy(&arguments),
    }
}

/// Makes the feedback of the `Call` of `builtin_call()` say it saw the
/// builtin `builtin`.
fn saw_builtin(snapshot: &mut Snapshot, builtin: Builtin) {
    snapshot.executables[0].feedback.call = snapshot.add(&[crate::snapshot::CallFeedbackSnapshot {
        target_builtin: Some(builtin),
        ..Default::default()
    }]);
}

/// Fake function memory: its flags at byte 8, and the builtin it is plus one
/// (if any) at byte 15, see `function_object_builtin` in the test layout.
fn fake_function(builtin: Option<Builtin>) -> u64 {
    let builtin = builtin.map_or(0, |builtin| builtin as u64 + 1);
    let memory: &'static mut [u64; 2] = Box::leak(Box::new([0, u64::from(FUNCTION_FLAG) | builtin << 56]));
    u64::from(value::OBJECT_TAG) << 48 | memory.as_ptr() as u64
}

#[test]
fn string_ranges_use_local_substring_cells() {
    use crate::snapshot::Intrinsic::{StringPrototypeSlice, StringPrototypeSubstr, StringPrototypeSubstring};

    #[jit_abi]
    extern "C" fn fallback(_vm: *mut u64, receiver: u64, start: i32, end: i32) -> u64 {
        receiver ^ (u64::from(start as u32) << 32) ^ u64::from(end as u32)
    }

    let call = |method, start: i32, end: i32, expected_length: Option<u32>, threshold, available| {
        let callee = fake_function(None);
        let source = low_cell(&[0, 0, 100, 0]);
        let receiver = u64::from(STRING_TAG) << 48 | source.as_ptr() as u64;
        let mut heap = [100u64, threshold];
        let block = FakeBlock::new(4, 0);
        let address = block.cell().as_ptr() as u64;
        let mut free_list = [address, address + available, 32];
        let instruction = builtin_call(argument(1), vec![argument(2), c(1)]);
        let program = assemble_returning_r5(instruction);
        let (result, _) = run_program_with_snapshot(
            &program,
            &[callee, receiver, value::int32(start)],
            |snapshot| {
                let constants = snapshot.executables[0].constants;
                snapshot[constants][1] = value::int32(end);
                saw_intrinsic(snapshot, method, callee);
                let feedback = snapshot.executables[0].feedback.call;
                snapshot[feedback][0].native_call = Some(crate::snapshot::NativeCallTarget {
                    function: crate::snapshot::CellId::from_address(callee & ((1 << 48) - 1)),
                    realm: snapshot.runtime.realm,
                    entry: None,
                    direct_getter: None,
                    host_member: None,
                });
                snapshot.runtime.helper_calls.0 = |intrinsic| match intrinsic {
                    StringPrototypeSlice | StringPrototypeSubstr | StringPrototypeSubstring => {
                        fallback as *const () as u64
                    }
                    _ => 0,
                };
                snapshot.runtime.substring_allocation = crate::snapshot::SubstringAllocationInfo {
                    allocator: free_list.as_mut_ptr() as u64,
                    cell_size: 32,
                    template: snapshot.add(&[0x1234, 0x400, 0, 0]),
                    template_slots: crate::snapshot::List::default(),
                    inline_capacity: 32,
                };
                let allocation = &mut snapshot.runtime.object_allocation;
                allocation.heap = heap.as_mut_ptr() as u64;
                allocation.heap_allocated_bytes_offset = 0;
                allocation.heap_threshold_offset = 8;
                allocation.local_cursor_offset = 0;
                allocation.local_end_offset = 8;
                allocation.local_stride_offset = 16;
            },
            |_| {},
        );
        assert_eq!(result.status, RETURNED);
        match expected_length {
            Some(100) => assert_eq!(result.value, receiver),
            Some(length) => {
                assert_eq!(result.value, u64::from(STRING_TAG) << 48 | address);
                assert_eq!(
                    block.cell(),
                    &[
                        0x1234,
                        0x400,
                        u64::from(length),
                        ((start as u64) << 32) | compressed(source)
                    ]
                );
                assert_eq!(heap[0], 132);
                assert_eq!(free_list[0], address + 32);
                return;
            }
            None => assert_eq!(result.value, fallback(core::ptr::null_mut(), receiver, start, end)),
        }
        assert_eq!(free_list[0], address);
        assert_eq!(heap[0], 100);
    };
    for method in [StringPrototypeSlice, StringPrototypeSubstring, StringPrototypeSubstr] {
        call(
            method,
            5,
            65,
            Some(if method == StringPrototypeSubstr { 65 } else { 60 }),
            132,
            32,
        );
        call(method, 0, i32::MAX, Some(100), 0, 0);
        call(method, 5, i32::MAX, Some(95), 132, 32);
        call(method, 1, 60, None, 131, 32);
        call(method, 1, 60, None, 132, 0);
        call(method, -1, 70, None, 132, 32);
        call(method, 0, i32::MIN, None, 132, 32);
        call(method, 0, 32, None, 132, 32);
        call(method, 80, 20, None, 132, 32);
    }
}

#[test]
fn string_character_reads_through_substrings() {
    // Distinguish the fallback and check that it receives the original index.
    #[jit_abi]
    extern "C" fn fallback(_vm: *mut u64, _string: u64, index: i32) -> u64 {
        0x20000 + index as u64
    }

    let read = |builtin: Builtin, source: &[u64], index: i32| {
        let program = assemble_returning_r5(builtin_call(argument(1), vec![argument(2)]));
        // A substring of length three starting at offset two.
        let storage = (2u64 << 32) | compressed(source);
        let substring = low_cell(&[0, 0b0100 << 8, 3, storage]);
        let string = u64::from(STRING_TAG) << 48 | substring.as_ptr() as u64;
        let (result, _) = run_program_with_snapshot(
            &program,
            &[fake_function(Some(builtin)), string, value::int32(index)],
            |snapshot| {
                snapshot.runtime.helper_calls.0 = |intrinsic| match intrinsic {
                    crate::snapshot::Intrinsic::StringCodeUnitAt | crate::snapshot::Intrinsic::StringCodePointAt => {
                        fallback as *const () as u64
                    }
                    _ => 0,
                };
                saw_builtin(snapshot, builtin);
            },
            |_| {},
        );
        assert_eq!(result.status, RETURNED);
        result.value
    };
    let unit = Builtin::StringPrototypeCharCodeAt;
    let point = Builtin::StringPrototypeCodePointAt;
    let short = low_cell(&[0, 0, 6, short_string_word(b"abcdef")]);
    let ascii = low_cell(&[0, 0, 8, fake_string_data(&[65, 66, 67, 68, 69, 70, 71, 72], false)]);
    let wide = low_cell(&[0, 0, 6, fake_string_data(&[0, 1, 0x96ea, 0xd83d, 0xde03, 2], true)]);
    let cut = low_cell(&[0, 0, 6, fake_string_data(&[0, 1, 2, 3, 0xd83d, 0xde03], true)]);
    assert_eq!(read(point, cut, 2), value::int32(0xd83d));
    let rope = low_cell(&[0, 0b10 << 8, 6, 0]);
    assert_eq!(read(unit, ascii, 2), value::int32(69));
    assert_eq!(read(unit, short, 2), value::int32(0x20002));
    assert_eq!(read(point, wide, 0), value::int32(0x96ea));
    assert_eq!(read(unit, wide, 1), value::int32(0xd83d));
    assert_eq!(read(point, wide, 1), value::int32(0x1f603));
    assert_eq!(read(point, wide, 2), value::int32(0xde03));
    assert_eq!(read(unit, rope, 2), value::int32(0x20002));
    assert_eq!(read(unit, ascii, 3), MARKER);
}

#[test]
fn string_character_builtin_calls() {
    let characters: &'static [u64; 256] = Box::leak(Box::new(core::array::from_fn(|character| {
        0x10_0000 + 64 * character as u64
    })));
    let run = |code_unit: bool, callee: u64, this_value: u64, index: u64, exited: bool| {
        let instruction = builtin_call(argument(1), vec![argument(2)]);
        let program = assemble_returning_r5(instruction.clone());
        let (result, _) = run_program_with_snapshot(
            &program,
            &[callee, this_value, index],
            |snapshot| {
                if exited {
                    snapshot.executables[0].exit_sites = snapshot.add(&[(program.offsets[1], ExitKind::BadType)]);
                }
                snapshot.runtime.layout.single_latin1_character_strings = characters.as_ptr() as u64;
                saw_builtin(
                    snapshot,
                    if code_unit {
                        Builtin::StringPrototypeCharCodeAt
                    } else {
                        Builtin::StringPrototypeCharAt
                    },
                );
            },
            |_| {},
        );
        if result.status == crate::code::JitStatus::Resume as u64 {
            return EXITED;
        }
        assert_eq!(result.status, RETURNED);
        result.value
    };
    let call = |code_unit, callee, this_value, index| run(code_unit, callee, this_value, index, false);
    let character = |character: u8| u64::from(STRING_TAG) << 48 | (0x10_0000 + 64 * u64::from(character));
    let (char_code_at, char_at) = (
        fake_function(Some(Builtin::StringPrototypeCharCodeAt)),
        fake_function(Some(Builtin::StringPrototypeCharAt)),
    );
    let units: Vec<u16> = "a\u{e9}".encode_utf16().collect();
    let string = with_length(fake_string_with_storage(fake_string_data(&units, true), false), 2);

    assert_eq!(call(true, char_code_at, string, value::int32(0)), value::int32(0x61));
    assert_eq!(call(true, char_code_at, string, value::int32(1)), value::int32(0xe9));
    let latin1 = fake_string_of_length(2, short_string_word(b"a\xe9"));
    assert_eq!(call(true, char_code_at, latin1, value::int32(1)), value::int32(0xe9));
    // The UTF-16 payload starts after a pad byte. Read both halves of a
    // pair separately, with an ASCII unit in the last slot.
    let wide = fake_string_of_length(3, 0x0062_de00_d83d_004d);
    assert_eq!(call(true, char_code_at, wide, value::int32(0)), value::int32(0xd83d));
    assert_eq!(call(true, char_code_at, wide, value::int32(1)), value::int32(0xde00));
    assert_eq!(call(false, char_at, wide, value::int32(2)), character(b'b'));
    assert_eq!(call(true, char_code_at, wide, value::int32(3)), MARKER);
    assert_eq!(call(false, char_at, string, value::int32(0)), character(b'a'));
    assert_eq!(call(false, char_at, string, value::int32(1)), character(0xe9));
    assert_eq!(call(false, char_at, latin1, value::int32(1)), character(0xe9));
    // The surrogate still needs the slow path.
    assert_eq!(call(false, char_at, wide, value::int32(0)), MARKER);
    // A non-string receiver exits once, then takes the slow path on recompilation.
    assert_eq!(call(true, char_code_at, value::int32(5), value::int32(0)), EXITED);
    assert_eq!(run(true, char_code_at, value::int32(5), value::int32(0), true), MARKER);
    // Indices out of bounds and of other types, and other callees take the slow path.
    assert_eq!(call(true, char_code_at, string, value::int32(2)), MARKER);
    assert_eq!(call(true, char_code_at, string, value::int32(-1)), MARKER);
    assert_eq!(call(true, char_code_at, string, 0.0f64.to_bits()), MARKER);
    assert_eq!(call(true, char_at, string, value::int32(0)), MARKER);
    assert_eq!(call(false, char_code_at, string, value::int32(0)), MARKER);
    assert_eq!(call(true, fake_function(None), string, value::int32(0)), MARKER);
    assert_eq!(call(true, value::UNDEFINED, string, value::int32(0)), MARKER);
}

/// `Math.round` like the spec defines it: the integer closest to the
/// number, halves rounded up, and -0 for numbers from -0.5 to -0.
fn js_round(number: f64) -> f64 {
    if !number.is_finite() {
        return number;
    }
    let floor = number.floor();
    let rounded = if number - floor >= 0.5 { floor + 1.0 } else { floor };
    if rounded == 0.0 && number.is_sign_negative() {
        -0.0
    } else {
        rounded
    }
}

/// `Math.sign`: -1 or 1, but NaN and the zeros for themselves.
fn js_sign(number: f64) -> f64 {
    if number.is_nan() || number == 0.0 {
        number
    } else {
        1.0f64.copysign(number)
    }
}

/// `Math.clz32`: the leading zero bits of ToUint32 of the number.
fn js_clz32(number: f64) -> f64 {
    let bits = if number.is_finite() {
        number.trunc().rem_euclid(4294967296.0) as u32
    } else {
        0
    };
    f64::from(bits.leading_zeros())
}

/// `Math.f16round`: the magnitude rounded to a multiple of its binary16
/// quantum, ties to even, and infinity above the largest finite half.
fn js_f16round(number: f64) -> f64 {
    if number.is_nan() || number.is_infinite() || number == 0.0 {
        return number;
    }
    let exponent = ((((number.to_bits() >> 52) & 0x7ff) as i32) - 1023).max(-14) - 10;
    let rounded = (number.abs() / 2f64.powi(exponent)).round_ties_even() * 2f64.powi(exponent);
    if rounded > 65504.0 {
        f64::INFINITY.copysign(number)
    } else {
        rounded.copysign(number)
    }
}

#[test]
fn math_builtin_calls() {
    type Reference = fn(f64) -> f64;
    let functions: [(Builtin, Reference); 10] = [
        (Builtin::MathAbs, f64::abs),
        (Builtin::MathFloor, f64::floor),
        (Builtin::MathCeil, f64::ceil),
        (Builtin::MathRound, js_round),
        (Builtin::MathTrunc, f64::trunc),
        (Builtin::MathSign, js_sign),
        (Builtin::MathClz32, js_clz32),
        (Builtin::MathFround, |number| f64::from(number as f32)),
        (Builtin::MathF16round, js_f16round),
        (Builtin::MathSqrt, f64::sqrt),
    ];
    // NB: Where the code exited before, it calls the slow path instead.
    let call_with = |builtin: Builtin, callee: u64, argument_value: u64, exited: bool| {
        let instruction = builtin_call(argument(2), vec![argument(1)]);
        let program = assemble_returning_r5(instruction.clone());
        let pc = program.offsets[1];
        let (result, _) = run_program_with_snapshot(
            &program,
            &[callee, argument_value, value::UNDEFINED],
            |snapshot| {
                saw_builtin(snapshot, builtin);
                if exited {
                    snapshot.executables[0].exit_sites =
                        snapshot.add(&[(pc, ExitKind::SlowPath), (pc, ExitKind::Overflow)]);
                }
            },
            |_| {},
        );
        if result.status == crate::code::JitStatus::Resume as u64 {
            return EXITED;
        }
        assert_eq!(result.status, RETURNED);
        result.value
    };
    let numbers = [
        0.0,
        -0.0,
        0.3,
        -0.3,
        0.5,
        -0.5,
        0.49999999999999994,
        -0.49999999999999994,
        1.5,
        -1.5,
        2.5,
        -2.5,
        4.7,
        -4.7,
        1e-300,
        -1e-300,
        4503599627370495.5,
        -4503599627370495.5,
        4503599627370496.0,
        9007199254740993.0,
        1e300,
        -1e300,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        2147483647.5,
        -2147483648.5,
    ];
    let integers = [0, 1, -1, 5, -7, i32::MAX, i32::MIN];
    for (builtin, reference) in functions {
        let callee = fake_function(Some(builtin));
        // NB: Before any exit at the site, the cases the slow path handles
        //     exit instead.
        for exited in [true, false] {
            let slow = if exited { MARKER } else { EXITED };
            for number in numbers {
                let expected = box_number(reference(number));
                assert_eq!(
                    call_with(builtin, callee, number.to_bits(), exited),
                    expected,
                    "builtin {builtin:?} of {number:?}"
                );
            }
            for integer in integers {
                // NB: The absolute value of the smallest int32 is no int32;
                //     the slow path makes it.
                let expected = if builtin == Builtin::MathAbs && integer == i32::MIN {
                    slow
                } else {
                    box_number(reference(f64::from(integer)))
                };
                assert_eq!(
                    call_with(builtin, callee, value::int32(integer), exited),
                    expected,
                    "builtin {builtin:?} of {integer}"
                );
            }
            // Other callees and arguments take the slow path.
            assert_eq!(
                call_with(
                    builtin,
                    fake_function(Some(Builtin::StringFromCharCode)),
                    value::int32(1),
                    exited
                ),
                slow
            );
            assert_eq!(call_with(builtin, fake_function(None), value::int32(1), exited), slow);
            assert_eq!(call_with(builtin, value::UNDEFINED, value::int32(1), exited), slow);
            assert_eq!(call_with(builtin, callee, value::UNDEFINED, exited), slow);
            assert_eq!(call_with(builtin, callee, value::TRUE, exited), slow);
        }
    }
}

#[jit_abi]
extern "C" fn fake_exp(number: f64) -> f64 {
    math::exp(number)
}

#[jit_abi]
extern "C" fn fake_log(number: f64) -> f64 {
    math::log(number)
}

#[jit_abi]
extern "C" fn fake_sin(number: f64) -> f64 {
    math::sin(number)
}

#[jit_abi]
extern "C" fn fake_cos(number: f64) -> f64 {
    math::cos(number)
}

#[jit_abi]
extern "C" fn fake_tan(number: f64) -> f64 {
    math::tan(number)
}

#[jit_abi]
extern "C" fn fake_pow(base: f64, exponent: f64) -> f64 {
    math::pow(base, exponent)
}

#[jit_abi]
extern "C" fn fake_acos(number: f64) -> f64 {
    math::acos(number)
}

#[jit_abi]
extern "C" fn fake_acosh(number: f64) -> f64 {
    math::acosh(number)
}

#[jit_abi]
extern "C" fn fake_asin(number: f64) -> f64 {
    math::asin(number)
}

#[jit_abi]
extern "C" fn fake_asinh(number: f64) -> f64 {
    math::asinh(number)
}

#[jit_abi]
extern "C" fn fake_atan(number: f64) -> f64 {
    math::atan(number)
}

#[jit_abi]
extern "C" fn fake_atanh(number: f64) -> f64 {
    math::atanh(number)
}

#[jit_abi]
extern "C" fn fake_atan2(y: f64, x: f64) -> f64 {
    math::atan2(y, x)
}

// NB: The fake hypot functions weigh each argument differently, so that a result tells which argument went where.
#[jit_abi]
extern "C" fn fake_hypot2(a: f64, b: f64) -> f64 {
    a + 10.0 * b
}

#[jit_abi]
extern "C" fn fake_hypot3(a: f64, b: f64, c: f64) -> f64 {
    a + 10.0 * b + 100.0 * c
}

#[jit_abi]
extern "C" fn fake_hypot4(a: f64, b: f64, c: f64, d: f64) -> f64 {
    a + 10.0 * b + 100.0 * c + 1000.0 * d
}

#[jit_abi]
extern "C" fn fake_cbrt(number: f64) -> f64 {
    math::cbrt(number)
}

#[jit_abi]
extern "C" fn fake_cosh(number: f64) -> f64 {
    math::cosh(number)
}

#[jit_abi]
extern "C" fn fake_expm1(number: f64) -> f64 {
    math::expm1(number)
}

#[jit_abi]
extern "C" fn fake_log1p(number: f64) -> f64 {
    math::log1p(number)
}

#[jit_abi]
extern "C" fn fake_log10(number: f64) -> f64 {
    math::log10(number)
}

#[jit_abi]
extern "C" fn fake_log2(number: f64) -> f64 {
    math::log2(number)
}

#[jit_abi]
extern "C" fn fake_sinh(number: f64) -> f64 {
    math::sinh(number)
}

#[jit_abi]
extern "C" fn fake_tanh(number: f64) -> f64 {
    math::tanh(number)
}

#[jit_abi]
extern "C" fn fake_random(_function: *const u8) -> f64 {
    0.25
}

/// What the fake clock of the tests says.
const FAKE_NOW: f64 = 1_766_300_000_123.0;

#[jit_abi]
extern "C" fn fake_date_now() -> f64 {
    FAKE_NOW
}

/// Every getter of a Date (see `date_getter_calls`).
#[jit_abi]
extern "C" fn fake_date_getter(time: f64) -> f64 {
    time / 1000.0
}

fn fake_float64_function(function: Float64Function) -> u64 {
    let function: *const () = match function {
        Float64Function::Exp => fake_exp as *const (),
        Float64Function::Log => fake_log as *const (),
        Float64Function::Sin => fake_sin as *const (),
        Float64Function::Cos => fake_cos as *const (),
        Float64Function::Tan => fake_tan as *const (),
        Float64Function::Pow => fake_pow as *const (),
        Float64Function::Acos => fake_acos as *const (),
        Float64Function::Acosh => fake_acosh as *const (),
        Float64Function::Asin => fake_asin as *const (),
        Float64Function::Asinh => fake_asinh as *const (),
        Float64Function::Atan => fake_atan as *const (),
        Float64Function::Atanh => fake_atanh as *const (),
        Float64Function::Atan2 => fake_atan2 as *const (),
        Float64Function::Hypot2 => fake_hypot2 as *const (),
        Float64Function::Hypot3 => fake_hypot3 as *const (),
        Float64Function::Hypot4 => fake_hypot4 as *const (),
        Float64Function::Cbrt => fake_cbrt as *const (),
        Float64Function::Cosh => fake_cosh as *const (),
        Float64Function::Expm1 => fake_expm1 as *const (),
        Float64Function::Log1p => fake_log1p as *const (),
        Float64Function::Log10 => fake_log10 as *const (),
        Float64Function::Log2 => fake_log2 as *const (),
        Float64Function::Sinh => fake_sinh as *const (),
        Float64Function::Tanh => fake_tanh as *const (),
        Float64Function::Random => fake_random as *const (),
        Float64Function::DateNow => fake_date_now as *const (),
        Float64Function::DateGetter(_) => fake_date_getter as *const (),
        Float64Function::TimeClip => fake_date_getter as *const (),
    };
    function as u64
}

/// Makes the feedback of the `Call` of `builtin_call()` say it saw only the
/// fake function `callee` (see `fake_function()`), which is `intrinsic`.
fn saw_intrinsic(snapshot: &mut Snapshot, intrinsic: crate::snapshot::Intrinsic, callee: u64) {
    snapshot.executables[0].feedback.call = snapshot.add(&[crate::snapshot::CallFeedbackSnapshot {
        target: Some(crate::snapshot::CellId::from_address(callee & ((1 << 48) - 1))),
        target_intrinsic: Some(intrinsic),
        ..Default::default()
    }]);
}

/// `Date.now()` calls the runtime's clock, where the callee is the function
/// the site saw, and exits for others.
#[test]
fn date_now_calls() {
    let date_now = fake_function(None);
    let call = |callee: u64| {
        let instruction = builtin_call(argument(1), vec![]);
        let program = assemble_returning_r5(instruction.clone());
        let (result, _) = run_program_with_snapshot(
            &program,
            &[callee, value::UNDEFINED],
            |snapshot| saw_intrinsic(snapshot, crate::snapshot::Intrinsic::DateNow, date_now),
            |_| {},
        );
        if result.status == crate::code::JitStatus::Resume as u64 {
            return EXITED;
        }
        assert_eq!(result.status, RETURNED);
        result.value
    };
    assert_eq!(call(date_now), box_number(FAKE_NOW));
    assert_eq!(call(fake_function(None)), EXITED);
}

/// A fake Date object of `time`.
fn fake_date(time: f64) -> u64 {
    let date: &'static mut [u64; 3] = Box::leak(Box::new([DATE_CLASS, 0, time.to_bits()]));
    object_value(date)
}

/// Runs a call of the fake function `callee` on `this_value`, at a site that
/// saw only the fake function `target`, which is `intrinsic`. Where
/// `exited`, the site exited for a `this` value of another type before.
fn call_date_intrinsic(
    intrinsic: crate::snapshot::Intrinsic,
    target: u64,
    callee: u64,
    this_value: u64,
    exited: bool,
) -> u64 {
    let instruction = builtin_call(argument(1), vec![]);
    let program = assemble_returning_r5(instruction.clone());
    let pc = program.offsets[1];
    let (result, _) = run_program_with_snapshot(
        &program,
        &[callee, this_value],
        |snapshot| {
            saw_intrinsic(snapshot, intrinsic, target);
            if exited {
                snapshot.executables[0].exit_sites = snapshot.add(&[(pc, ExitKind::BadType)]);
            }
        },
        |_| {},
    );
    if result.status == crate::code::JitStatus::Resume as u64 {
        return EXITED;
    }
    assert_eq!(result.status, RETURNED);
    result.value
}

/// `Date.prototype.getTime()` loads the time value of Date objects, and
/// exits for other `this` values, or calls the slow path where that
/// happened before.
#[test]
fn date_get_time_calls() {
    let get_time = fake_function(None);
    let intrinsic = crate::snapshot::Intrinsic::DatePrototypeGetTime;
    for exited in [false, true] {
        for time in [
            0.0,
            -0.0,
            1.0,
            -1.0,
            1.7e12,
            -8.64e15,
            8.64e15,
            2147483647.0,
            2147483648.0,
            f64::NAN,
        ] {
            assert_eq!(
                call_date_intrinsic(intrinsic, get_time, get_time, fake_date(time), exited),
                box_number(time),
                "time value {time:?}"
            );
        }
        let slow = if exited { MARKER } else { EXITED };
        let plain_object: &'static mut [u64; 3] = Box::leak(Box::new([PLAIN_OBJECT_CLASS, 0, 0]));
        for other in [
            object_value(plain_object),
            value::int32(1),
            0.5f64.to_bits(),
            value::UNDEFINED,
        ] {
            assert_eq!(
                call_date_intrinsic(intrinsic, get_time, get_time, other, exited),
                slow,
                "this value {other:#x}"
            );
        }
        assert_eq!(
            call_date_intrinsic(intrinsic, get_time, fake_function(None), fake_date(1.0), exited),
            EXITED
        );
    }
}

/// The getters of a Date call the runtime's function of its time value (a
/// fake that divides it by 1000), and box the result.
#[test]
fn date_getter_calls() {
    let getter = fake_function(None);
    for date_getter in [crate::ir::DateGetter::Hours, crate::ir::DateGetter::UtcSeconds] {
        let intrinsic = crate::snapshot::Intrinsic::DatePrototypeGetter(date_getter);
        for exited in [false, true] {
            for time in [0.0, 2000.0, -8.64e15, 1500.0, f64::NAN] {
                assert_eq!(
                    call_date_intrinsic(intrinsic, getter, getter, fake_date(time), exited),
                    box_number(time / 1000.0),
                    "time value {time:?}"
                );
            }
            let slow = if exited { MARKER } else { EXITED };
            assert_eq!(
                call_date_intrinsic(intrinsic, getter, getter, value::UNDEFINED, exited),
                slow
            );
        }
    }
}

/// `Math.random()` draws in the code from the generator state of the realm of
/// the function, which the runtime's function seeds: the numbers and the
/// states are those of XorShift128+.
#[test]
fn math_random_calls() {
    // NB: The words of the fake realm after its header are the state (see
    //     `realm_random_number_generator_state` in the test layout), and the
    //     fake function points to the realm at byte 16 (see
    //     `native_function_realm`).
    let realm = low_cell(&[0, 0, 0]);
    let function: &'static mut [u64; 3] = Box::leak(Box::new([
        0,
        u64::from(FUNCTION_FLAG) | (Builtin::MathRandom as u64 + 1) << 56,
        compressed(realm),
    ]));
    let callee = u64::from(value::OBJECT_TAG) << 48 | function.as_ptr() as u64;
    let draw = || {
        let instruction = builtin_call(argument(0), vec![]);
        let program = assemble_returning_r5(instruction.clone());
        let (result, _) = run_program_with_snapshot(
            &program,
            &[callee],
            |snapshot| saw_builtin(snapshot, Builtin::MathRandom),
            |_| {},
        );
        assert_eq!(result.status, RETURNED);
        result.value
    };

    // NB: A state of all zeros is one the runtime has not seeded yet. The fake function of the runtime leaves it.
    assert_eq!(draw(), box_number(0.25));
    assert_eq!(realm[1..], [0, 0]);

    for seed in [
        [1, 2],
        [0, 1],
        [1, 0],
        [0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210],
        [u64::MAX; 2],
    ] {
        realm[1..].copy_from_slice(&seed);
        let [mut low, mut high] = seed;
        for _ in 0..4 {
            // http://vigna.di.unimi.it/ftp/papers/xorshiftplus.pdf
            let (mut s1, s0) = (low, high);
            let sum = s0.wrapping_add(s1);
            s1 ^= s1 << 23;
            s1 ^= s1 >> 18;
            s1 ^= s0 ^ (s0 >> 5);
            (low, high) = (s0, s1);
            let bits = sum.wrapping_add(s1) & ((1 << 53) - 1);
            let expected = bits as f64 * (1.0 / (1u64 << 53) as f64);
            assert_eq!(draw(), box_number(expected), "after {seed:x?}");
            assert_eq!(realm[1..], [low, high], "after {seed:x?}");
        }
    }
}

/// `Math.hypot` of two to four numbers calls the runtime's function of that
/// many doubles, with each number in its argument register, and arguments
/// that are no numbers take the slow path (which exits before it was taken).
#[test]
fn math_hypot_calls() {
    let callee = fake_function(Some(Builtin::MathHypot));
    // NB: The frame of the tests has three arguments: the callee and two
    //     values, which the calls pass in the order `order` says.
    let call_with = |order: &[u32], first: u64, second: u64| {
        let arguments = order.iter().map(|&index| argument(index)).collect();
        let instruction = builtin_call(argument(0), arguments);
        let program = assemble_returning_r5(instruction.clone());
        let (result, _) = run_program_with_snapshot(
            &program,
            &[callee, first, second],
            |snapshot| saw_builtin(snapshot, Builtin::MathHypot),
            |_| {},
        );
        if result.status == crate::code::JitStatus::Resume as u64 {
            return EXITED;
        }
        assert_eq!(result.status, RETURNED);
        result.value
    };
    let (a, b) = (0.5f64.to_bits(), 2.0f64.to_bits());
    assert_eq!(call_with(&[1, 2], a, b), box_number(20.5));
    assert_eq!(call_with(&[2, 1, 2], a, b), box_number(207.0));
    assert_eq!(call_with(&[1, 2, 2, 1], a, b), box_number(720.5));
    assert_eq!(call_with(&[2, 1, 1, 2], value::int32(-3), b), box_number(1672.0));
    assert_eq!(call_with(&[1, 2], a, value::UNDEFINED), EXITED);
}

#[test]
fn math_function_calls() {
    type Reference = fn(f64, f64) -> f64;
    let functions: [(Builtin, Reference); 21] = [
        (Builtin::MathExp, |number, _| math::exp(number)),
        (Builtin::MathLog, |number, _| math::log(number)),
        (Builtin::MathSin, |number, _| math::sin(number)),
        (Builtin::MathCos, |number, _| math::cos(number)),
        (Builtin::MathTan, |number, _| math::tan(number)),
        (Builtin::MathPow, f64::powf),
        (Builtin::MathAcos, |number, _| math::acos(number)),
        (Builtin::MathAcosh, |number, _| math::acosh(number)),
        (Builtin::MathAsin, |number, _| math::asin(number)),
        (Builtin::MathAsinh, |number, _| math::asinh(number)),
        (Builtin::MathAtan, |number, _| math::atan(number)),
        (Builtin::MathAtanh, |number, _| math::atanh(number)),
        (Builtin::MathAtan2, math::atan2),
        (Builtin::MathCbrt, |number, _| math::cbrt(number)),
        (Builtin::MathCosh, |number, _| math::cosh(number)),
        (Builtin::MathExpm1, |number, _| math::expm1(number)),
        (Builtin::MathLog1p, |number, _| math::log1p(number)),
        (Builtin::MathLog10, |number, _| math::log10(number)),
        (Builtin::MathLog2, |number, _| math::log2(number)),
        (Builtin::MathSinh, |number, _| math::sinh(number)),
        (Builtin::MathTanh, |number, _| math::tanh(number)),
    ];
    // NB: Where the code exited before, it calls the slow path instead.
    let call_with = |builtin: Builtin, callee: u64, argument0: u64, argument1: u64, exited: bool| {
        let arguments = if matches!(builtin, Builtin::MathPow | Builtin::MathAtan2) {
            vec![argument(1), argument(2)]
        } else {
            vec![argument(1)]
        };
        let instruction = builtin_call(argument(0), arguments);
        let program = assemble_returning_r5(instruction.clone());
        let pc = program.offsets[1];
        let (result, _) = run_program_with_snapshot(
            &program,
            &[callee, argument0, argument1],
            |snapshot| {
                saw_builtin(snapshot, builtin);
                if exited {
                    snapshot.executables[0].exit_sites = snapshot.add(&[(pc, ExitKind::SlowPath)]);
                }
            },
            |_| {},
        );
        if result.status == crate::code::JitStatus::Resume as u64 {
            return EXITED;
        }
        assert_eq!(result.status, RETURNED);
        result.value
    };
    let numbers = [
        0.0,
        -0.0,
        0.5,
        -0.5,
        2.0,
        10.0,
        -3.25,
        1e300,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
    ];
    for (builtin, reference) in functions {
        let callee = fake_function(Some(builtin));
        // NB: Before any exit at the site, the cases the slow path handles
        //     exit instead.
        for exited in [true, false] {
            let slow = if exited { MARKER } else { EXITED };
            for number in numbers {
                for exponent in [3.0, -0.5] {
                    let expected = box_number(reference(number, exponent));
                    assert_eq!(
                        call_with(builtin, callee, number.to_bits(), exponent.to_bits(), exited),
                        expected,
                        "builtin {builtin:?} of {number:?} and {exponent:?}"
                    );
                }
            }
            for integer in [0, 1, -1, 7, i32::MAX, i32::MIN] {
                let expected = box_number(reference(f64::from(integer), 2.0));
                assert_eq!(
                    call_with(builtin, callee, value::int32(integer), value::int32(2), exited),
                    expected,
                    "builtin {builtin:?} of {integer}"
                );
            }
            // Other callees and arguments take the slow path.
            let one = value::int32(1);
            assert_eq!(
                call_with(
                    builtin,
                    fake_function(Some(Builtin::StringFromCharCode)),
                    one,
                    one,
                    exited
                ),
                slow
            );
            assert_eq!(call_with(builtin, fake_function(None), one, one, exited), slow);
            assert_eq!(call_with(builtin, value::UNDEFINED, one, one, exited), slow);
            assert_eq!(call_with(builtin, callee, value::UNDEFINED, one, exited), slow);
            assert_eq!(call_with(builtin, callee, value::TRUE, one, exited), slow);
        }
    }
    // So does an exponent that is no number.
    let one = value::int32(1);
    assert_eq!(
        call_with(
            Builtin::MathPow,
            fake_function(Some(Builtin::MathPow)),
            one,
            value::UNDEFINED,
            false
        ),
        EXITED
    );
    assert_eq!(
        call_with(
            Builtin::MathPow,
            fake_function(Some(Builtin::MathPow)),
            one,
            value::UNDEFINED,
            true
        ),
        MARKER
    );
}

/// The fake string `string`, with its length set to `length`.
fn with_length(string: u64, length: u32) -> u64 {
    let address = (string & 0xFFFF_FFFF_FFFF) as *mut u64;
    // SAFETY: Fake strings are four leaked words, the third of which holds the length.
    unsafe { address.add(2).write(u64::from(length)) };
    string
}

/// A fake string of `length` code units with the storage word `storage`
/// (at `primitive_string_storage`), not interned.
fn fake_string_of_length(length: u32, storage: u64) -> u64 {
    let memory: &'static mut [u64; 4] = Box::leak(Box::new([0, 0, u64::from(length), storage]));
    u64::from(STRING_TAG) << 48 | memory.as_ptr() as u64
}

/// The storage word of a short string of ASCII `bytes`.
fn short_string_word(bytes: &[u8]) -> u64 {
    let mut word = [0u8; 8];
    word[0] = (bytes.len() as u8) << 2 | 1;
    if !bytes.is_ascii() {
        word[0] |= ak::SHORT_LATIN1_FLAG as u8;
    }
    word[1..=bytes.len()].copy_from_slice(bytes);
    u64::from_le_bytes(word)
}

#[test]
fn strict_equality_of_strings_by_length_and_storage() {
    // NB: The slow path makes no `true` of the `MARKER` it writes.
    let equals = |lhs: u64, rhs: u64| {
        let instruction = compare_instruction(
            Comparison::StrictlyEquals,
            r(5),
            argument(0),
            OperationInput::Operand(argument(1)),
        );
        match run_instruction_with(GENERAL_FEEDBACK, instruction, &[lhs, rhs]) {
            (_, 1) => MARKER,
            (result, _) => result,
        }
    };
    let short = |bytes: &[u8]| fake_string_of_length(bytes.len() as u32, short_string_word(bytes));
    let long = |length: u32| fake_string_of_length(length, fake_string_data(&vec![1; length as usize], false));
    assert_eq!(equals(short(b"ab"), short(b"ab")), value::TRUE);
    assert_eq!(equals(short(b"ab"), short(b"ac")), value::FALSE);
    assert_eq!(equals(short(b"ab"), short(b"abc")), value::FALSE);
    assert_eq!(equals(short(b"abcdefg"), short(b"abcdefg")), value::TRUE);
    assert_eq!(equals(long(20), long(21)), value::FALSE);
    assert_eq!(equals(short(b"abc"), long(4)), value::FALSE);
    let storage = fake_string_data(&[1; 20], false);
    let same_storage = || fake_string_of_length(20, storage);
    assert_eq!(equals(same_storage(), same_storage()), value::TRUE);
    let other = fake_string_of_length(20, fake_string_data(&[2; 20], false));
    assert_eq!(equals(long(20), other), value::FALSE);
    let late = fake_string_of_length(5, fake_string_data(&[1, 1, 1, 1, 2], false));
    assert_eq!(equals(long(5), late), MARKER);
    // Equal prefixes, different widths and unresolved contents need the slow path.
    assert_eq!(equals(long(20), long(20)), MARKER);
    assert_eq!(
        equals(long(20), fake_string_of_length(20, fake_string_data(&[1; 20], true))),
        MARKER
    );
    assert_eq!(equals(short(b"abc"), long(3)), MARKER);
    assert_eq!(equals(long(3), short(b"abc")), MARKER);
    assert_eq!(
        equals(long(3), fake_string_of_length(3, fake_string_data(&[2; 3], false))),
        MARKER
    );
    assert_eq!(equals(fake_string_of_length(3, 0), short(b"abc")), MARKER);
    assert_eq!(equals(long(20), fake_string_of_length(20, 0)), MARKER);
    assert_eq!(
        equals(fake_string_of_length(20, 0), fake_string_of_length(20, 0)),
        MARKER
    );
    // The parts of a deferred string can look like the storage word of a short string.
    let deferred = with_length(fake_string_with_storage(short_string_word(b"abc"), true), 3);
    assert_eq!(equals(deferred, short(b"abc")), MARKER);
    assert_eq!(equals(short(b"abc"), deferred), MARKER);
    // They can also look like the address of the other string's storage.
    let deferred = with_length(fake_string_with_storage(storage, true), 20);
    assert_eq!(equals(deferred, same_storage()), MARKER);
    assert_eq!(equals(same_storage(), deferred), MARKER);
}

#[test]
fn strict_equality_to_a_constant_short_string() {
    let short = |bytes: &[u8]| fake_string_of_length(bytes.len() as u32, short_string_word(bytes));
    let long = |length: u32| fake_string_of_length(length, fake_string_data(&vec![1; length as usize], false));
    let boolean = |boolean| if boolean { value::TRUE } else { value::FALSE };
    let constant = short(b"abc");
    let compile = |comparison| {
        let instruction = compare_instruction(comparison, r(5), argument(0), OperationInput::Operand(c(0)));
        let program = assemble_returning_r5(instruction.clone());
        let (snapshot, compiled) = compile_program(&program, |snapshot| {
            snapshot.executables[0].feedback.arith = snapshot.add(&[GENERAL_FEEDBACK]);
            let mut constants = snapshot[snapshot.executables[0].constants].to_vec();
            let mut words = vec![0; constants.len()];
            constants[0] = constant;
            words[0] = short_string_word(b"abc");
            snapshot.executables[0].constants = snapshot.add(&constants);
            snapshot.executables[0].short_string_constants = snapshot.add(&words);
        });
        move |argument: u64| instruction_result(run_compiled_program(&snapshot, &compiled, &[argument], |_| {}))
    };
    let (equals, not_equals) = (
        compile(Comparison::StrictlyEquals),
        compile(Comparison::StrictlyInequals),
    );
    let deferred = |length: u32| with_length(fake_string_with_storage(short_string_word(b"abc"), true), length);
    for (argument, equal) in [
        (constant, true),
        (short(b"abc"), true),
        (short(b"abd"), false),
        (short(b"ab"), false),
        (short(b"abcd"), false),
        (long(20), false),
        // Strings of other lengths are different before they are resolved.
        (deferred(20), false),
        (value::int32(3), false),
        (value::UNDEFINED, false),
        (double(1.5), false),
    ] {
        assert_eq!(equals(argument), (boolean(equal), 0));
        assert_eq!(not_equals(argument), (boolean(!equal), 0));
    }
    // Strings of the same length that are not short, or not resolved, need the slow path.
    for argument in [long(3), deferred(3)] {
        assert_eq!(equals(argument).1, 1);
        assert_eq!(not_equals(argument).1, 1);
    }
}

#[test]
fn short_string_concatenations_through_the_fly_string_cache() {
    const MULTIPLIER: u64 = 0x9e37_79b1_85eb_ca87;
    let index = |word: u64| (word.wrapping_mul(MULTIPLIER) >> 54) as usize;
    let cache: &'static mut [u64; 1024] = Box::leak(Box::new([0; 1024]));
    let cache_address = cache.as_ptr() as u64;
    let ab = short_string_word(b"ab");
    let cached = fake_string_of_length(2, ab);
    cache[index(ab)] = cached & ((1 << 48) - 1);
    let latin1 = short_string_word(b"\xe9\xf6");
    let cached_latin1 = fake_string_of_length(2, latin1);
    cache[index(latin1)] = cached_latin1 & ((1 << 48) - 1);
    let a7 = short_string_word(b"a7");
    let cached_a7 = fake_string_of_length(2, a7);
    cache[index(a7)] = cached_a7 & ((1 << 48) - 1);
    // The VM's strings of the integers below 10: only 7 has one.
    let numbers: &'static mut [u64; 10] = Box::leak(Box::new([0; 10]));
    numbers[7] = fake_string_of_length(1, short_string_word(b"7")) & ((1 << 48) - 1);
    let numbers_address = numbers.as_ptr() as u64;
    // The VM's cache of the strings of larger integers, entries of the
    // integer and its string: only 1000 has one, in the entry of 1004 too.
    let a1000 = short_string_word(b"a1000");
    let cached_a1000 = fake_string_of_length(5, a1000);
    cache[index(a1000)] = cached_a1000 & ((1 << 48) - 1);
    let large_numbers: &'static mut [[u64; 2]; 4] = Box::leak(Box::new([[0; 2]; 4]));
    large_numbers[0] = [
        1000,
        fake_string_of_length(4, short_string_word(b"1000")) & ((1 << 48) - 1),
    ];
    let large_numbers_address = large_numbers.as_ptr() as u64;
    let concatenate = |lhs: u64, rhs: u64| {
        let program = assemble_returning_r5(add(r(5), argument(0), argument(1)));
        let (result, _) = run_program_with_snapshot(
            &program,
            &[lhs, rhs],
            |snapshot| {
                snapshot.runtime.rope_allocation = crate::snapshot::RopeAllocationInfo {
                    allocator: 1,
                    cell_size: 64,
                    template: snapshot.add(&[0; 8]),
                    template_slots: crate::snapshot::List::default(),
                    lhs_offset: 32,
                    rhs_offset: 36,
                    length_offset: 16,
                    min_length: 8,
                    max_length: (1 << 30) - 2,
                    slow_path: 0,
                };
                snapshot.runtime.layout.fly_string_cache = cache_address;
                snapshot.runtime.layout.fly_string_hash_multiplier = MULTIPLIER;
                snapshot.runtime.layout.fly_string_hash_shift = 54;
                snapshot.runtime.layout.numeric_string_cache = numbers_address;
                snapshot.runtime.layout.numeric_string_cache_size = 10;
                snapshot.runtime.layout.large_numeric_string_cache = large_numbers_address;
                snapshot.runtime.layout.large_numeric_string_cache_mask = 3;
                snapshot.runtime.layout.large_numeric_string_cache_entry_size = 16;
                snapshot.runtime.layout.large_numeric_string_cache_number = 0;
                snapshot.runtime.layout.large_numeric_string_cache_string = 8;
                // ArithFeedback::String and ArithFeedback::Int32.
                snapshot.executables[0].feedback.arith = snapshot.add(&[1 << 3 | 1]);
            },
            |_| {},
        );
        assert_eq!(result.status, RETURNED);
        result.value
    };
    let short = |bytes: &[u8]| fake_string_of_length(bytes.len() as u32, short_string_word(bytes));
    assert_eq!(concatenate(short(b"a"), short(b"b")), cached);
    assert_eq!(concatenate(short(b"\xe9"), short(b"\xf6")), cached_latin1);
    assert_eq!(concatenate(fake_string_of_length(1, 0x0100_0045), short(b"b")), MARKER);
    let deferred = |bytes: &[u8]| {
        with_length(
            fake_string_with_storage(short_string_word(bytes), true),
            bytes.len() as u32,
        )
    };
    assert_eq!(concatenate(deferred(b"a"), short(b"b")), MARKER);
    assert_eq!(concatenate(short(b"a"), deferred(b"b")), MARKER);
    // Results the cache does not have, and strings that are not short, take
    // the slow path.
    assert_eq!(concatenate(short(b"b"), short(b"a")), MARKER);
    assert_eq!(concatenate(short(b"ab"), short(b"c")), MARKER);
    assert_eq!(concatenate(fake_string_of_length(1, 0x10_0000), short(b"b")), MARKER);
    assert_eq!(concatenate(short(b"a"), fake_string_of_length(1, 0)), MARKER);
    // Integers the VM has strings of concatenate like their strings.
    assert_eq!(concatenate(short(b"a"), value::int32(7)), cached_a7);
    assert_eq!(concatenate(value::int32(7), short(b"a")), MARKER);
    assert_eq!(concatenate(short(b"a"), value::int32(6)), MARKER);
    assert_eq!(concatenate(short(b"a"), value::int32(-7)), MARKER);
    assert_eq!(concatenate(short(b"a"), value::int32(10)), MARKER);
    assert_eq!(concatenate(short(b"a"), value::int32(1000)), cached_a1000);
    assert_eq!(concatenate(short(b"a"), value::int32(1004)), MARKER);
    assert_eq!(concatenate(short(b"a"), value::int32(1001)), MARKER);
}

#[test]
fn typeof_of_every_kind_of_value() {
    let strings = crate::snapshot::TypeofStrings {
        number: 1,
        undefined: 2,
        object: 3,
        string: 4,
        symbol: 5,
        boolean: 6,
        bigint: 7,
        function: 8,
    };
    let type_of = |value: u64| {
        let program = assemble_returning_r5(Instruction::Typeof {
            dst: r(5),
            src: argument(0),
        });
        let (result, _) = run_program_with_snapshot(
            &program,
            &[value],
            |snapshot| snapshot.runtime.layout.typeof_strings = strings,
            |_| {},
        );
        assert_eq!(result.status, RETURNED);
        result.value
    };
    assert_eq!(type_of(value::int32(1)), strings.number);
    assert_eq!(type_of(1.5f64.to_bits()), strings.number);
    assert_eq!(type_of(0x7FF8_0000_0000_0000), strings.number);
    assert_eq!(type_of(f64::INFINITY.to_bits()), strings.number);
    assert_eq!(type_of(value::UNDEFINED), strings.undefined);
    assert_eq!(type_of(value::NULL), strings.object);
    assert_eq!(type_of(value::TRUE), strings.boolean);
    assert_eq!(type_of(fake_string(false)), strings.string);
    assert_eq!(type_of(u64::from(SYMBOL_TAG) << 48 | 0x1000), strings.symbol);
    assert_eq!(type_of(u64::from(BIGINT_TAG) << 48 | 0x1000), strings.bigint);
    assert_eq!(type_of(object_value(&PLAIN_OBJECTS[0])), strings.object);
    assert_eq!(type_of(object_value(&HTMLDDA_OBJECT)), strings.undefined);
    assert_eq!(type_of(fake_function(None)), strings.function);

    // A callable with [[IsHTMLDDA]] is "undefined" even when branching
    // directly on the type test.
    let callable = [0, u64::from(HTMLDDA_FLAG | FUNCTION_FLAG), 0, 0];
    let program = assemble(|label| {
        vec![
            Instruction::Enter,
            Instruction::Typeof {
                dst: r(5),
                src: argument(0),
            },
            compare_jump_instruction(
                Comparison::StrictlyEquals,
                r(5),
                OperationInput::Operand(c(1)),
                false,
                label(3),
                label(4),
            ),
            Instruction::Return { value: c(1) },
            Instruction::Return { value: c(0) },
        ]
    });
    for kind in [strings.undefined, strings.object, strings.function] {
        let (result, _) = run_program_with_snapshot(
            &program,
            &[object_value(&callable)],
            |snapshot| {
                snapshot.runtime.layout.typeof_strings = strings;
                let constants = snapshot.executables[0].constants;
                snapshot[constants][1] = kind;
            },
            |_| {},
        );
        assert_eq!(result.status, RETURNED);
        assert_eq!(
            result.value,
            if kind == strings.undefined {
                kind
            } else {
                value::int32(0)
            }
        );
    }
}

#[test]
fn named_and_keyed_loads_through_the_vm_keyed_lookup_cache() {
    const NAME: u64 = 0x1234_5678_0000_5001;
    let mut fake = FakeCachedObject::new(&[value::int32(10), value::int32(11)]);
    // The access's own cache has nothing.
    fake.caches[1] = 0;
    let mut cache = vec![[0u64; 8]; keyed_property_cache::ENTRY_COUNT];
    fake.keyed_lookup_cache.set(cache.as_ptr() as u64);
    let shape = fake.shape.as_ptr() as u64;
    let [primary, secondary] = keyed_property_cache::indices(shape, NAME);
    let (key, other_key) = (FakeKeyString::new(NAME), FakeKeyString::new(0x6001));
    let get = |fake: &FakeCachedObject, key: u64| {
        let (result, _) = fake.run(get_element_of_argument(1), &[fake.value(), key]);
        assert_eq!(result.status, RETURNED);
        result.value
    };
    assert_eq!(get(&fake, key.value()), MARKER);
    // An own property of the shape, with the shape's dictionary generation.
    let entry = &mut cache[primary];
    entry[0] = 3 | 5 << 32;
    entry[1] = 1;
    entry[3] = shape;
    entry[6] = NAME;
    assert_eq!(get(&fake, key.value()), value::int32(11));
    assert_eq!(get(&fake, fake_string_with_storage(NAME, true)), MARKER);
    // A site that went megamorphic before or after compilation can use the VM cache
    // when the most recent entry has a different key.
    fake.caches[1] = fake.entry.as_ptr() as u64 | 2;
    assert_eq!(get(&fake, key.value()), value::int32(11));
    fake.megamorphic_in_snapshot.set(true);
    assert_eq!(get(&fake, key.value()), value::int32(11));
    // Megamorphic named loads use that same entry, even with no local data.
    fake.caches[1] = 0;
    fake.property_key_name = NAME;
    assert_eq!(fake.get(fake.value()), value::int32(11));
    // The JIT should also find the entry in the second slot.
    cache.swap(primary, secondary);
    assert_eq!(fake.get(fake.value()), value::int32(11));
    assert_eq!(get(&fake, key.value()), value::int32(11));
    // Other names, keys that are not names, other generations and other
    // kinds of entries miss.
    assert_eq!(get(&fake, other_key.value()), MARKER);
    assert_eq!(get(&fake, value::TRUE), MARKER);
    cache[secondary][0] = 3 | 6 << 32;
    assert_eq!(fake.get(fake.value()), MARKER);
    assert_eq!(get(&fake, key.value()), MARKER);
    cache[secondary][0] = 5 | 5 << 32;
    assert_eq!(get(&fake, key.value()), MARKER);

    // Symbols use the same tagged addresses as PropertyKey, distinct from string identities.
    let symbol = value::tagged(value::SYMBOL_TAG) | 0x5000;
    let identity = 0x5000 | libjs_abi::PROPERTY_KEY_SYMBOL_FLAG as u64;
    let [slot, _] = keyed_property_cache::indices(shape, identity);
    cache[slot][0] = 3 | 5 << 32;
    cache[slot][1] = 0;
    cache[slot][3] = shape;
    cache[slot][6] = identity;
    assert_eq!(get(&fake, symbol), value::int32(10));
    assert_eq!(get(&fake, symbol + 8), MARKER);
    std::hint::black_box(&cache);
}

#[test]
fn named_and_keyed_stores_through_the_vm_keyed_store_cache() {
    const NAME: u64 = 0x1234_5678_0000_5001;
    const WRITES_DATA_PROPERTY: u64 = 1 << 40;
    let mut fake = FakeCachedObject::new(&[value::int32(10), value::int32(11)]);
    // The access's own cache has nothing.
    fake.caches[1] = 0;
    let mut cache = vec![[0u64; 8]; keyed_property_cache::ENTRY_COUNT];
    fake.keyed_store_cache.set(cache.as_ptr() as u64);
    let shape = fake.shape.as_ptr() as u64;
    let [primary, secondary] = keyed_property_cache::indices(shape, NAME);
    let (key, other_key) = (FakeKeyString::new(NAME), FakeKeyString::new(0x6001));
    // Returns how often the slow path ran.
    let put = |fake: &FakeCachedObject, key: u64, value: u64| {
        let (result, slow_paths) = fake.run(
            Instruction::PutByValue {
                keyed_feedback: 0,
                base: argument(0),
                property: argument(1),
                src: argument(2),
                kind: 0,
                cache: 1,
            },
            &[fake.value(), key, value],
        );
        assert_eq!(result.status, RETURNED);
        slow_paths
    };
    assert_eq!(put(&fake, key.value(), value::int32(20)), 1);
    assert_eq!(fake.properties[2], value::int32(11));
    // A writable own data property of the shape, with the shape's
    // dictionary generation.
    // Put the matching entry in the second slot with the same name on a different shape in the first.
    cache[primary][6] = NAME;
    let entry = &mut cache[secondary];
    entry[0] = 2 | 5 << 32;
    entry[1] = 1 | WRITES_DATA_PROPERTY;
    entry[3] = shape;
    entry[6] = NAME;
    assert_eq!(put(&fake, key.value(), value::int32(21)), 0);
    assert_eq!(put(&fake, fake_string_with_storage(NAME, true), value::int32(22)), 1);
    assert_eq!(fake.properties[2], value::int32(21));
    fake.megamorphic_in_snapshot.set(true);
    fake.property_key_name = NAME;
    assert_eq!(fake.put(fake.value(), value::int32(30)), 0);
    assert_eq!(fake.properties[2], value::int32(30));
    // Other names, keys that are not names, other generations, other
    // kinds of entries and accessors miss.
    assert_eq!(put(&fake, other_key.value(), value::int32(22)), 1);
    assert_eq!(put(&fake, value::TRUE, value::int32(22)), 1);
    cache[secondary][0] = 2 | 6 << 32;
    assert_eq!(fake.put(fake.value(), value::int32(22)), 1);
    assert_eq!(put(&fake, key.value(), value::int32(22)), 1);
    cache[secondary][0] = 2 | 5 << 32;
    cache[secondary][1] = 1;
    assert_eq!(put(&fake, key.value(), value::int32(22)), 1);
    cache[secondary][1] = 1 | WRITES_DATA_PROPERTY;
    let accessor = u64::from(0xFFFC_u16) << 48 | 0x1000;
    fake.properties[2] = accessor;
    assert_eq!(put(&fake, key.value(), value::int32(22)), 1);
    assert_eq!(fake.properties[2], accessor);

    let symbol = value::tagged(value::SYMBOL_TAG) | 0x5000;
    let identity = 0x5000 | libjs_abi::PROPERTY_KEY_SYMBOL_FLAG as u64;
    let [slot, _] = keyed_property_cache::indices(shape, identity);
    cache[slot][0] = 2 | 5 << 32;
    cache[slot][1] = WRITES_DATA_PROPERTY;
    cache[slot][3] = shape;
    cache[slot][6] = identity;
    assert_eq!(put(&fake, symbol, value::int32(23)), 0);
    assert_eq!(fake.properties[1], value::int32(23));
    assert_eq!(put(&fake, symbol + 8, value::int32(24)), 1);
    std::hint::black_box(&cache);
}

#[test]
fn get_by_value_of_numbers_and_booleans_through_property_caches() {
    // One fake prototype for both, whose cache entry is for `key`.
    let mut prototype = FakeCachedObject::new(&[value::int32(6), value::int32(7)]);
    let key = u64::from(STRING_TAG) << 48 | 0x5000;
    prototype.entry[6] = key;
    prototype.caches[1] = prototype.entry.as_ptr() as u64;
    let address = prototype.object.as_ptr() as u64;
    let get = |base: u64, prototypes: PrimitivePrototypes| {
        let (result, _) = prototype.run_with_prototypes(get_element_of_argument(1), &[base, key], prototypes);
        assert_eq!(result.status, RETURNED);
        result.value
    };
    let both = PrimitivePrototypes {
        number: Some(address),
        boolean: Some(address),
        string: Some(address),
    };
    assert_eq!(get(value::int32(-3), both), value::int32(7));
    assert_eq!(get(1.5f64.to_bits(), both), value::int32(7));
    assert_eq!(get(value::TRUE, both), value::int32(7));
    assert_eq!(get(prototype.value(), both), value::int32(7));
    // Strings have own properties, which the caches do not know.
    assert_eq!(get(fake_string(true), both), MARKER);
    assert_eq!(get(value::UNDEFINED, both), MARKER);
    assert_eq!(get(value::NULL, both), MARKER);
    assert_eq!(get(value::int32(1), PrimitivePrototypes::default()), MARKER);
    assert_eq!(get(value::FALSE, PrimitivePrototypes::default()), MARKER);
}

#[test]
fn get_by_id_of_missing_properties_through_property_caches() {
    let mut fake = FakeCachedObject::new(&[value::int32(10)]);
    fake.set_entry(6, 0, false);
    assert_eq!(fake.get(fake.value()), value::UNDEFINED);
    // Objects with properties their shapes do not describe take the probe,
    // then the slow path.
    fake.object[1] = u64::from(FLAG_HAS_PROPERTIES_BEYOND_SHAPE);
    assert_eq!(fake.get(fake.value()), MARKER);
    fake.object[1] = 0;
    // Shapes with a prototype need a valid prototype chain.
    fake.shape[0] = 0x8000;
    assert_eq!(fake.get(fake.value()), MARKER);
    let mut validity = vec![1u64];
    fake.entry[5] = validity.as_ptr() as u64;
    assert_eq!(fake.get(fake.value()), value::UNDEFINED);
    validity[0] = 0;
    std::hint::black_box(&validity);
    assert_eq!(fake.get(fake.value()), MARKER);
}

#[test]
fn get_by_id_of_strings_through_property_caches() {
    // The fake `%String.prototype%`, whose cache entry is for its property 1.
    let string_prototype = FakeCachedObject::new(&[value::int32(6), value::int32(7)]);
    let address = string_prototype.object.as_ptr() as u64;
    let string = fake_string(true);
    let get = |base: u64, with_string_prototype: bool| {
        let (result, _) = string_prototype.run_with_prototypes(
            Instruction::GetById {
                dst: r(5),
                base: argument(0),
                property: crate::bytecode::PropertyKeyTableIndex(0),
                cache: 1,
            },
            &[base],
            PrimitivePrototypes {
                string: with_string_prototype.then_some(address),
                ..PrimitivePrototypes::default()
            },
        );
        assert_eq!(result.status, RETURNED);
        result.value
    };
    assert_eq!(get(string, true), value::int32(7));
    assert_eq!(get(string_prototype.value(), true), value::int32(7));
    // Without a `%String.prototype%`, strings take the slow path, like
    // other primitives always do.
    assert_eq!(get(string, false), MARKER);
    assert_eq!(get(value::int32(1), true), MARKER);
}

#[test]
fn get_by_id_of_numbers_and_booleans_through_property_caches() {
    // One fake prototype for both, whose cache entry is for its property 1.
    let prototype = FakeCachedObject::new(&[value::int32(6), value::int32(7)]);
    let address = prototype.object.as_ptr() as u64;
    let get = |base: u64, prototypes: PrimitivePrototypes| {
        let (result, _) = prototype.run_with_prototypes(
            Instruction::GetById {
                dst: r(5),
                base: argument(0),
                property: crate::bytecode::PropertyKeyTableIndex(0),
                cache: 1,
            },
            &[base],
            prototypes,
        );
        assert_eq!(result.status, RETURNED);
        result.value
    };
    let both = PrimitivePrototypes {
        number: Some(address),
        boolean: Some(address),
        ..PrimitivePrototypes::default()
    };
    assert_eq!(get(value::int32(-3), both), value::int32(7));
    assert_eq!(get(1.5f64.to_bits(), both), value::int32(7));
    assert_eq!(get(value::TRUE, both), value::int32(7));
    assert_eq!(get(prototype.value(), both), value::int32(7));
    // Other primitives, and primitives without a prototype in the
    // snapshot, take the slow path.
    assert_eq!(get(value::UNDEFINED, both), MARKER);
    assert_eq!(get(value::NULL, both), MARKER);
    assert_eq!(get(fake_string(true), both), MARKER);
    assert_eq!(get(value::int32(1), PrimitivePrototypes::default()), MARKER);
    assert_eq!(get(value::FALSE, PrimitivePrototypes::default()), MARKER);
}

#[test]
fn get_by_id_of_strings_through_megamorphic_property_caches() {
    let mut string_prototype = FakeCachedObject::new(&[value::int32(6), value::int32(7)]);
    let address = string_prototype.object.as_ptr() as u64;
    let shape = string_prototype.shape.as_ptr() as u64;
    const NAME: u64 = 0x5001;
    let mut data = vec![[0u64; 8]; keyed_property_cache::ENTRY_COUNT];
    let [index, _] = keyed_property_cache::indices(shape, NAME);
    data[index].copy_from_slice(&string_prototype.entry);
    data[index][6] = NAME;
    string_prototype.megamorphic_in_snapshot.set(true);
    string_prototype.property_key_name = NAME;
    string_prototype.keyed_lookup_cache.set(data.as_ptr() as u64);
    string_prototype.caches[1] = 0;
    let (result, _) = string_prototype.run_with_prototypes(
        Instruction::GetById {
            dst: r(5),
            base: argument(0),
            property: crate::bytecode::PropertyKeyTableIndex(0),
            cache: 1,
        },
        &[fake_string(true)],
        PrimitivePrototypes {
            string: Some(address),
            ..PrimitivePrototypes::default()
        },
    );
    assert_eq!(result.status, RETURNED);
    assert_eq!(result.value, value::int32(7));
    std::hint::black_box(&data);
}

#[test]
fn keyed_accesses_of_missing_and_added_properties_through_property_caches() {
    const ENTRY_WORDS: usize = 8;
    let mut fake = FakeCachedObject::new(&[value::int32(10), value::int32(11), value::EMPTY]);
    fake.object[0] = PLAIN_OBJECT_CLASS;
    fake.object[1] = u64::from(FLAG_IS_EXTENSIBLE);
    let shape = fake.shape.as_ptr() as u64;
    let key = u64::from(STRING_TAG) << 48 | 0x5000;
    let other_key = u64::from(STRING_TAG) << 48 | 0x6000;
    let mut data = vec![0u64; ENTRY_WORDS];
    fake.caches[1] = data.as_ptr() as u64;
    let set_entry = |data: &mut Vec<u64>, entry_type: u64, offset: u64, new_shape: u64, shape: u64| {
        data[..ENTRY_WORDS].fill(0);
        data[0] = entry_type | 5 << 32;
        data[1] = offset | 1 << 40;
        data[2] = new_shape;
        data[3] = shape;
        data[6] = key;
    };
    let get = |fake: &FakeCachedObject, key: u64| {
        let (result, _) = fake.run(get_element_of_argument(1), &[fake.value(), key]);
        assert_eq!(result.status, RETURNED);
        result.value
    };
    let put = |fake: &FakeCachedObject, key: u64, value: u64| {
        let (result, slow_paths) = fake.run(
            Instruction::PutByValue {
                keyed_feedback: 0,
                base: argument(0),
                property: argument(1),
                src: argument(2),
                kind: 0,
                cache: 1,
            },
            &[fake.value(), key, value],
        );
        assert_eq!(result.status, RETURNED);
        slow_paths
    };

    // Missing properties of plain objects.
    set_entry(&mut data, 6, 0, 0, shape);
    assert_eq!(get(&fake, key), value::UNDEFINED);
    assert_eq!(get(&fake, other_key), MARKER);
    fake.object[1] = u64::from(FLAG_HAS_PROPERTIES_BEYOND_SHAPE);
    assert_eq!(get(&fake, key), MARKER);
    fake.object[1] = 0;

    // Changes of existing properties.
    set_entry(&mut data, 2, 1, 0, shape);
    assert_eq!(put(&fake, key, value::NULL), 0);
    assert_eq!(fake.properties[2], value::NULL);

    // Additions, from the shape the entry adds a property to.
    let new_shape = low_cell(&[0; 12]);
    new_shape[10] = 3 | 5 << 32;
    let new_shape_address = new_shape.as_ptr() as u64;
    set_entry(&mut data, 1, 2, new_shape_address, shape);
    assert_eq!(put(&fake, other_key, value::TRUE), 1);
    assert_eq!(put(&fake, key, value::TRUE), 0);
    assert_eq!(fake.object[6], compressed(new_shape));
    assert_eq!(fake.properties[3], value::TRUE);
    // Objects that already have the new shape take the slow path.
    assert_eq!(put(&fake, key, value::FALSE), 1);
    assert_eq!(fake.properties[3], value::TRUE);
    // So do objects that may not cache additions.
    fake.object[6] = compressed(fake.shape);
    fake.object[1] = u64::from(FLAG_IS_EXTENSIBLE | FLAG_HAS_MAGICAL_LENGTH);
    assert_eq!(put(&fake, key, value::FALSE), 1);
    assert_eq!(fake.object[6], compressed(fake.shape));
    std::hint::black_box(&data);
}

#[test]
fn put_by_id_through_property_caches() {
    let accessor = u64::from(0xFFFC_u16) << 48 | 0x1000;
    let mut fake = FakeCachedObject::new(&[value::int32(10), value::int32(11), accessor]);
    fake.set_entry(2, 1, true);
    assert_eq!(fake.put(fake.value(), value::NULL), 0);
    assert_eq!(fake.properties[2], value::NULL);
    // Entries that do not write data properties, accessors, prototypes,
    // other shapes and non-objects take the probe, then the slow path.
    fake.set_entry(1, 0, false);
    assert_eq!(fake.put(fake.value(), value::TRUE), 1);
    fake.set_entry(1, 2, true);
    assert_eq!(fake.put(fake.value(), value::TRUE), 1);
    fake.set_entry(1, 0, true);
    fake.entry[4] = 8;
    assert_eq!(fake.put(fake.value(), value::TRUE), 1);
    fake.set_entry(1, 0, true);
    fake.entry[3] = 8;
    assert_eq!(fake.put(fake.value(), value::TRUE), 1);
    assert_eq!(fake.properties[1], value::int32(10));
    assert_eq!(fake.put(value::UNDEFINED, value::TRUE), 1);
}

#[test]
fn in_of_array_elements() {
    let validity = low_cell(&[1]);
    let object_prototype = low_cell(&[0; 8]);
    let array_prototype = low_cell(&[0; 8]);
    array_prototype[6] = compressed(low_cell(&[compressed(object_prototype)]));
    let elements = [value::int32(10), value::EMPTY, value::int32(12)];
    let mut holey = FakeArray::new(FLAG_HAS_MAGICAL_LENGTH, HOLEY, 3, &elements, 3);
    holey.object[6] = compressed(low_cell(&[compressed(array_prototype)]));
    let mut empty = FakeArray::new(FLAG_HAS_MAGICAL_LENGTH, 0, 0, &[], 0);
    empty.object[6] = holey.object[6];

    let program = assemble(|_| {
        vec![
            Instruction::Enter,
            Instruction::In {
                dst: r(5),
                lhs: argument(0),
                rhs: argument(1),
            },
            Instruction::Return { value: r(5) },
        ]
    });
    let (snapshot, compiled) = compile_program(&program, |snapshot| {
        snapshot.runtime.default_array_prototype_chain_watchpoint_set =
            Some(CellId::from_address(validity.as_ptr() as u64));
        snapshot.runtime.array_prototype = CellId::from_address(array_prototype.as_ptr() as u64);
        snapshot.runtime.object_prototype = CellId::from_address(object_prototype.as_ptr() as u64);
    });
    let has = |key: u64, object: u64| {
        instruction_result(run_compiled_program(&snapshot, &compiled, &[key, object], |_| {})).0
    };
    assert_eq!(has(value::int32(0), holey.value()), value::TRUE);
    assert_eq!(has(value::int32(2), holey.value()), value::TRUE);
    assert_eq!(has(value::int32(1), holey.value()), value::FALSE);
    assert_eq!(has(value::int32(3), holey.value()), value::FALSE);
    assert_eq!(has(value::int32(0), empty.value()), value::FALSE);

    // With an invalidated watchpoint we can still check the prototypes directly.
    validity[0] = 0;
    std::hint::black_box(&validity);
    assert_eq!(has(value::int32(1), holey.value()), value::FALSE);

    // An indexed property on the prototype makes misses take the slow path.
    array_prototype[3] = u64::from(PACKED) | 1 << 32;
    assert_eq!(has(value::int32(0), empty.value()), MARKER);
    assert_eq!(has(value::int32(1), holey.value()), MARKER);
    assert_eq!(has(value::int32(3), holey.value()), MARKER);
    assert_eq!(has(value::int32(-1), holey.value()), MARKER);
    assert_eq!(has(value::UNDEFINED, holey.value()), MARKER);
    assert_eq!(has(value::int32(0), value::int32(0)), MARKER);
}

/// The words of the fake VM that the fake rope string slow path records
/// its strings in.
const VM_ROPE_STRINGS_WORDS: [usize; 2] = [10, 11];

/// The fake `RopeAllocationInfo::slow_path`: records its strings, and
/// returns `ROPE_FROM_RUNTIME`.
#[jit_abi]
extern "C" fn fake_create_rope_string(vm: *mut u64, lhs: u64, rhs: u64) -> u64 {
    // SAFETY: The fake VM has room for the words the fakes here use.
    unsafe {
        vm.add(VM_ROPE_STRINGS_WORDS[0]).write(lhs);
        vm.add(VM_ROPE_STRINGS_WORDS[1]).write(rhs);
    }
    ROPE_FROM_RUNTIME
}

/// The cell pointer the fake rope string slow path returns.
const ROPE_FROM_RUNTIME: u64 = 0x7654_3210;

#[test]
fn rope_strings_come_from_the_runtime_without_a_local_free_cell() {
    // A fake heap (allocated bytes and threshold), and a block whose
    // one cell is free if `free`.
    let concatenate = |lhs: u64, rhs: u64, threshold: u64, free: bool| {
        let mut heap = vec![100u64, threshold];
        let block = FakeBlock::new(8, 0);
        let address = block.cell().as_ptr() as u64;
        let mut free_list = if free {
            vec![address, address + 64, 64]
        } else {
            vec![0, 0, 64]
        };
        let program = assemble_returning_r5(add(r(5), argument(0), argument(1)));
        let (result, machine) = run_program_with_snapshot(
            &program,
            &[lhs, rhs],
            |snapshot| {
                snapshot.runtime.rope_allocation = crate::snapshot::RopeAllocationInfo {
                    allocator: free_list.as_mut_ptr() as u64,
                    cell_size: 64,
                    template: snapshot.add(&[0x1234; 8]),
                    template_slots: crate::snapshot::List::default(),
                    lhs_offset: 32,
                    rhs_offset: 36,
                    length_offset: 16,
                    min_length: 8,
                    max_length: (1 << 30) - 2,
                    slow_path: fake_create_rope_string as *const () as u64,
                };
                let allocation = &mut snapshot.runtime.object_allocation;
                allocation.heap = heap.as_mut_ptr() as u64;
                allocation.heap_allocated_bytes_offset = 0;
                allocation.heap_threshold_offset = 8;
                allocation.local_cursor_offset = 0;
                allocation.local_end_offset = 8;
                allocation.local_stride_offset = 16;
                // ArithFeedback::String.
                snapshot.executables[0].feedback.arith = snapshot.add(&[1 << 3]);
            },
            |_| {},
        );
        assert_eq!(result.status, RETURNED);
        let strings = VM_ROPE_STRINGS_WORDS.map(|word| machine.vm[word]);
        (result.value, strings, block.cell()[..6].to_vec(), address)
    };
    let pointer = |string: u64| string & ((1 << 48) - 1);
    let string = |pointer: u64| u64::from(STRING_TAG) << 48 | pointer;
    let (lhs, rhs) = (fake_string_of_length(5, 0), fake_string_of_length(4, 0));

    // A local free cell becomes the rope string.
    let (result, strings, cell, address) = concatenate(lhs, rhs, 10_000, true);
    assert_eq!((result, strings), (string(address), [0, 0]));
    // NB: The halves are compressed, and the heap region base is 0 here.
    let compressed = |string: u64| (pointer(string) >> 3) & u64::from(u32::MAX);
    assert_eq!(
        cell,
        [
            0x1234,
            0x1234,
            9,
            0x1234,
            compressed(lhs) | compressed(rhs) << 32,
            0x1234
        ]
    );

    // Without one, or without room before the next collection, the runtime
    // makes it.
    for (threshold, free) in [(10_000, false), (150, true)] {
        let (result, strings, _, _) = concatenate(lhs, rhs, threshold, free);
        assert_eq!(result, string(ROPE_FROM_RUNTIME));
        assert_eq!(strings, [pointer(lhs), pointer(rhs)]);
    }
}

#[test]
fn concatenations_that_are_keys_take_the_strings_the_vm_remembers() {
    // The VM's cache of the concatenations that became keys, with entries
    // of four words.
    const MASK: u64 = 7;
    let index = |lhs: u64, rhs: u64| (((lhs >> 4) ^ (rhs >> 4).wrapping_mul(33)) & MASK) as usize;
    // A concatenation, which is the key of a keyed access if `key`, with a
    // local free cell for a rope string.
    let concatenate = |cache: &[u64], lhs: u64, rhs: u64, key: bool| {
        let mut heap = vec![100u64, 10_000];
        let block = FakeBlock::new(8, 0);
        let address = block.cell().as_ptr() as u64;
        let mut free_list = vec![address, address + 64, 64];
        let program = assemble(|_| {
            let mut instructions = vec![Instruction::Enter, add(r(5), argument(0), argument(1))];
            if key {
                instructions.push(Instruction::GetByValue {
                    keyed_feedback: 0,
                    dst: r(6),
                    base: argument(2),
                    property: r(5),
                    cache: 0,
                });
            }
            instructions.push(Instruction::Return { value: r(5) });
            instructions
        });
        let (result, _) = run_program_with_snapshot(
            &program,
            &[lhs, rhs, value::int32(0)],
            |snapshot| {
                snapshot.runtime.rope_allocation = crate::snapshot::RopeAllocationInfo {
                    allocator: free_list.as_mut_ptr() as u64,
                    cell_size: 64,
                    template: snapshot.add(&[0x1234; 8]),
                    template_slots: crate::snapshot::List::default(),
                    lhs_offset: 32,
                    rhs_offset: 36,
                    length_offset: 16,
                    min_length: 8,
                    max_length: (1 << 30) - 2,
                    slow_path: fake_create_rope_string as *const () as u64,
                };
                snapshot.runtime.layout.key_concatenation_cache = cache.as_ptr() as u64;
                snapshot.runtime.layout.key_concatenation_cache_mask = MASK as u32;
                snapshot.runtime.layout.key_concatenation_cache_entry_size = 32;
                snapshot.runtime.layout.key_concatenation_cache_lhs = 0;
                snapshot.runtime.layout.key_concatenation_cache_rhs = 8;
                snapshot.runtime.layout.key_concatenation_cache_string = 16;
                let allocation = &mut snapshot.runtime.object_allocation;
                allocation.heap = heap.as_mut_ptr() as u64;
                allocation.heap_allocated_bytes_offset = 0;
                allocation.heap_threshold_offset = 8;
                allocation.local_cursor_offset = 0;
                allocation.local_end_offset = 8;
                allocation.local_stride_offset = 16;
                // ArithFeedback::String.
                snapshot.executables[0].feedback.arith = snapshot.add(&[1 << 3]);
            },
            |_| {},
        );
        assert_eq!(result.status, RETURNED);
        (result.value, u64::from(STRING_TAG) << 48 | address)
    };
    let (lhs, rhs) = (fake_string_of_length(5, 0), fake_string_of_length(4, 0));
    let remembered = fake_string_of_length(9, 0);
    let mut cache = vec![0u64; 4 * (MASK as usize + 1)];

    // Nothing is remembered: a rope string.
    let (result, rope) = concatenate(&cache, lhs, rhs, true);
    assert_eq!(result, rope);

    // The string that is remembered for both strings is the key.
    let entry = 4 * index(lhs, rhs);
    cache[entry..entry + 3].copy_from_slice(&[lhs, rhs, remembered]);
    assert_eq!(concatenate(&cache, lhs, rhs, true).0, remembered);

    // Other concatenations make rope strings, and so does a key whose
    // entry remembers another string on either side.
    let (result, rope) = concatenate(&cache, lhs, rhs, false);
    assert_eq!(result, rope);
    for other in [[rhs, rhs], [lhs, lhs]] {
        cache[entry..entry + 2].copy_from_slice(&other);
        let (result, rope) = concatenate(&cache, lhs, rhs, true);
        assert_eq!(result, rope);
    }

    // Short strings never come from the key cache. With no fly string
    // cache, the runtime makes them directly.
    let (short_lhs, short_rhs) = (fake_string_of_length(3, 0), fake_string_of_length(4, 0));
    let entry = 4 * index(short_lhs, short_rhs);
    cache[entry..entry + 3].copy_from_slice(&[short_lhs, short_rhs, remembered]);
    let from_runtime = u64::from(STRING_TAG) << 48 | ROPE_FROM_RUNTIME;
    for key in [false, true] {
        assert_eq!(concatenate(&cache, short_lhs, short_rhs, key).0, from_runtime);
    }
}
