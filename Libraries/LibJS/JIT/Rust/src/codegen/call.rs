/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Direct calls (`Op::CallDirect`): JIT code calls the single callee a
//! `Call` instruction saw the way the interpreter's `Call` fast path does.
//! It builds the callee's frame on the interpreter stack with plain stores,
//! links it to the calling frame (marked as returning to a native caller)
//! and enters the callee's JIT code, loading its entry at call time since
//! the callee may be compiled (or discarded) at any time. When the callee
//! returns, JIT code pops its frame with the bookkeeping of the interpreter's
//! `Return`. Callees without JIT code, and callees whose JIT code exits to
//! the interpreter, are run to completion by `RuntimeInfo::finish_direct_call`.
//!
//! Dynamic calls: calls of other callees, and generic `Call` nodes, call any
//! ECMAScript function the interpreter's `Call` fast path could call the same
//! way, with the frame layout read from the function object at call time
//! (`RuntimeInfo::dynamic_calls`). Calls the fast path cannot make take the
//! generic path through `RuntimeInfo::jit_call`.
//!
//! Native calls (`Op::CallNative`): JIT code calls the single native
//! function a `Call` instruction saw in the lightweight frame the
//! interpreter's `Call` fast path builds for raw native functions, and lets
//! the runtime unwind the frame if the function throws.

use ak::Zone;
use ak::ZoneVec;
use libjs_abi::INLINED_CALL_SITE_BIT;

use super::Codegen;
use super::RegisterList;
use crate::CompileFailure;
use crate::asm::Address;
use crate::asm::Condition;
use crate::asm::Fpr;
use crate::asm::Gpr;
use crate::asm::GprSet;
use crate::asm::Label;
use crate::asm::NewCell;
use crate::asm::PortableMacroAssembler;
use crate::asm::Scale;
use crate::asm::StoreAddress;
use crate::bytecode::ACCUMULATOR_REGISTER;
use crate::bytecode::DecodedInstruction;
use crate::bytecode::Instruction;
use crate::bytecode::OpCode;
use crate::bytecode::Operand;
use crate::bytecode::RESERVED_REGISTER_COUNT;
use crate::bytecode::THIS_VALUE_REGISTER;
use crate::code::JitStatus;
use crate::code::SiteKind;
use crate::ir::AccessorPart;
use crate::ir::ElementsKind;
use crate::ir::GenericCall;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::value;
use crate::regalloc::Location;
use crate::relocation::CellConstant;
use crate::relocation::CellEncoding;
use crate::relocation::CompressedCell;
use crate::snapshot::CellId;
use crate::snapshot::DirectCallTarget;
use crate::snapshot::EnvironmentTemplateSnapshot;
use crate::snapshot::InlinedFunctionSnapshot;
use crate::snapshot::Intrinsic;
use crate::snapshot::NativeCallTarget;
use crate::snapshot::RawNativeResult;
use crate::snapshot::RuntimeOffsets;

/// A field JIT code stores a constant into: its offset, its size in bytes, and its value (in the low `size` bytes).
pub(super) type ConstantField = (u32, u32, Field);

/// The value of a constant field, whose type alone says whether it is a cell the code embeds (see
/// `crate::relocation`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Field {
    /// Plain bits, never a cell.
    Bits(u64),
    /// A value of 8 bytes, which is a cell if its tag says so.
    Value(u64),
    /// A cell, or null, in 8 bytes.
    Cell(CellId),
    /// The compressed pointer of a cell, or null, in 4 bytes.
    CompressedCell(CompressedCell),
}

/// Maximum number of arguments to copy onto the stack for a variable-length call.
const MAX_ARGUMENTS_ON_STACK: u32 = 16;

/// The temps of a direct call with inputs or of a native accessor call.
pub const DIRECT_CALL_TEMPS: u8 = 3;

/// Where a call finds one of its operands.
#[derive(Debug, Default, Clone, Copy)]
pub(super) enum CallOperand {
    /// The frame slot of a bytecode operand.
    Slot(crate::bytecode::Operand),
    /// A spill slot on the native stack.
    Spill(u32),
    /// A slot of the compiled function's frame, even after the slow path
    /// has materialized the frames of the inlined calls.
    FrameHome(u32),
    /// A register: an input of the call's node, or a value loaded already.
    Register(Gpr),
    /// A tagged value, which may be a cell the code embeds.
    Constant(u64),
    #[default]
    Empty,
}

/// What `emit_js_call()` worked out about a `Call` instruction before
/// emitting it.
struct JsCall<'a> {
    executable: u32,
    pc: u32,
    next_pc: u32,
    dst: Operand,
    callee: Operand,
    this_value: Operand,
    arguments: &'a [Operand],
    /// The `CallDirect` node taking its operands as inputs, if any.
    input_node: Option<NodeId>,
    /// Whether the call is of the function of an accessor, by a property
    /// access: checks before it established that it calls the target, with
    /// an object as the `this` value, so it takes no slow path. Its operands
    /// are only in its inputs.
    is_accessor_call: bool,
    site: Option<InlinedCallSite>,
    callee_operand: CallOperand,
    this_operand: CallOperand,
    argument_operands: ZoneVec<'a, CallOperand>,
    /// The registers a direct call builds the callee's frame with.
    callee_frame: Gpr,
    temp: Gpr,
    aux: Gpr,
    argument_count: u32,
    /// The runtime helper, only needed when a check can branch to it.
    slow: Option<Label>,
    /// The call through the call stub, unnecessary for a known callee.
    dynamic_call: Option<Label>,
    leave: Label,
}

/// A direct call falls through when its callee returns normally. All
/// other paths rejoin it at `returned` or leave the compiled function.
pub(super) struct DeferredDirectCall<'a> {
    node: NodeId,
    call: JsCall<'a>,
    /// Where the code goes on with the value the callee returned, whose frame
    /// is still there.
    callee_returned: Label,
    not_returned: Label,
    returned: Label,
    /// For the `get` trap of a proxy: where its result needs the full check
    /// against the target, and where the code goes on with the result.
    proxy_get: Option<[Label; 2]>,
}

/// What a call of the `get` trap of a proxy keeps in the operand record (see
/// `Locals::record`): the proxy's target, and then also the trap's result.
pub(super) const PROXY_GET_RECORD_BYTES: u32 = 16;

/// The header of a new interpreter frame.
struct FrameHeader {
    function: InlinedFunctionSnapshot,
    executable: CellId,
    passed_argument_count: u32,
    /// The number of argument slots: at least the formal parameter count.
    argument_count: u32,
    slot_count: u32,
    return_pc: u32,
    dst: u32,
    /// Set for frames whose caller waits for them in native code.
    returns_to_native_caller: bool,
}

/// A direct or native call in an inlined callee that runs without the frames
/// of the inlined calls it is in (see `Op::CallDirect`).
struct InlinedCallSite {
    /// The index of its `SiteKind::Call` site.
    index: u32,
    /// The pc of the call of the compiled function the call is inlined in.
    outer_pc: u32,
    /// The room for the frames of the inlined calls below the callee's frame.
    frame_bytes: u32,
    /// How many inlined calls the call is in.
    depth: usize,
}

impl InlinedCallSite {
    /// What the callee's frame has as its return pc: the site (see
    /// `INLINED_CALL_SITE_BIT`).
    fn return_pc(&self) -> u32 {
        INLINED_CALL_SITE_BIT | self.index
    }
}

/// The frame of an inlined call, which compiled code pushes for a slow path or call in the callee.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct InlineFrame<'a> {
    /// The callee, an executable of the snapshot.
    pub(super) executable: u32,
    pub(super) call_pc: u32,
    pub(super) return_pc: u32,
    pub(super) dst: u32,
    pub(super) passed_argument_count: u32,
    /// The new target of a frame that constructs, which returns `this` unless its callee returns an object.
    pub(super) construct_new_target: Option<CellId>,
    /// The callee's `this`, if it has one.
    pub(super) this: Option<Gpr>,
    /// The address of the closure that a frame of an inlined closure runs, with its environments.
    pub(super) closure: Option<Gpr>,
    /// The slots of arguments with their constant values, or nothing where a value must be stored once the frame is
    /// pushed. Other arguments are undefined.
    pub(super) initial_arguments: &'a [(u32, Option<u64>)],
    /// The size of the running frame if that is a frame of an inlined call pushed before.
    pub(super) previous_frame_size: Option<i32>,
}

/// The fields of a new interpreter frame that do not depend on its function.
struct FrameHeaderConstants {
    passed_argument_count: u32,
    return_pc: u32,
    dst: u32,
    returns_to_native_caller: bool,
}

/// The registers among `operands`.
fn registers_of(operands: impl IntoIterator<Item = CallOperand>) -> RegisterList<Gpr> {
    let mut registers = GprSet::EMPTY;
    for operand in operands {
        if let CallOperand::Register(register) = operand {
            registers = registers.with(register);
        }
    }
    registers.iter().collect()
}

impl<'a, M: PortableMacroAssembler> Codegen<'a, '_, M> {
    fn boxed_object(&self, cell: CellId) -> u64 {
        self.cell_encoding.value_of(cell, u64::from(value::OBJECT_TAG) << 48)
    }

    /// Its inputs in registers are where `registers` says.
    pub(super) fn emit_call_direct(
        &mut self,
        node: NodeId,
        executable: u32,
        pc: u32,
        registers: &super::InputRegisters,
    ) -> Result<(), CompileFailure> {
        let invalid = |reason| CompileFailure::InvalidBytecode { pc, reason };
        let decoded = self.decoded(executable, pc)?;
        let Op::CallDirect { target, .. } = self.graph.node(node).op else {
            return Err(invalid("direct call of another node"));
        };
        let target: DirectCallTarget = *self
            .graph
            .direct_call_targets
            .get(target as usize)
            .ok_or(invalid("direct call of a missing target"))?;
        if self.stores_operands(node) {
            let mut operands = self.spare_operands.take();
            operands.clear();
            crate::builder::js_call_operands(decoded.instruction).for_each_input(|operand| operands.push(operand));
            self.emit_store_operand_inputs(node, &operands, registers)?;
            self.spare_operands = operands;
        }
        self.emit_js_call(executable, pc, Some((target, node)), None)
    }

    /// Whether the call `node` takes all its operands as inputs anywhere and
    /// stores them to their frame slots (see `Op::CallDirect`).
    fn stores_operands(&self, node: NodeId) -> bool {
        matches!(
            self.graph.node(node).op,
            Op::CallDirect {
                stores_operands: true,
                ..
            } | Op::CallNative {
                stores_operands: true,
                ..
            }
        )
    }

    /// Whether the callee input of the direct or native call `node` (if it
    /// has inputs) is the constant `function`, as after the check of a
    /// global function's value, which makes checking it again unnecessary.
    fn callee_is_target_constant(&self, node: Option<NodeId>, function: CellId) -> bool {
        node.is_some_and(|node| self.input_is_constant_function(node, 0, function))
    }

    /// Whether input `index` of the direct or native call `node` (if it has
    /// inputs) is the constant `function`.
    fn input_is_constant_function(&self, node: NodeId, index: usize, function: CellId) -> bool {
        let inputs = &self.graph.node(node).inputs;
        !self.stores_operands(node)
            && inputs
                .get(index)
                .is_some_and(|input| self.graph.node(*input).op == Op::Constant(self.boxed_object(function)))
    }

    /// After a call that left its result in its destination slot (not one
    /// in an inlined callee without the frames of its inlined calls, which
    /// has it in the return register already): loads it into the node's
    /// output.
    fn emit_load_call_result(
        &mut self,
        node: NodeId,
        dst: crate::bytecode::Operand,
        site: Option<&InlinedCallSite>,
    ) -> Result<(), CompileFailure> {
        if site.is_some() || self.graph.node(node).repr.is_none() {
            return Ok(());
        }
        let address = self.slot_address(dst.raw())?;
        self.masm.load64(M::RETURN_GPRS[0], &address);
        Ok(())
    }

    /// A generic `Call`, with its operands in their frame slots: of the site's
    /// single native callee (or the native function `Function.prototype.call`
    /// forwarded every call to) in a native frame like `CallNative` makes it,
    /// where the callee is that function, else through the dynamic call path
    /// (see `CallFeedbackSnapshot::native_call_of_generic_call()`).
    pub(super) fn emit_generic_js_call(
        &mut self,
        executable: u32,
        pc: u32,
        call: Option<GenericCall>,
    ) -> Result<(), CompileFailure> {
        let decoded = self.decoded(executable, pc)?;
        let Instruction::Call {
            dst,
            callee,
            this_value,
            arguments,
            ..
        } = decoded.instruction
        else {
            return self.emit_dynamic_js_call(executable, pc, call);
        };
        let Some((target, call_function)) = call.and_then(|call| call.native) else {
            return self.emit_dynamic_js_call(executable, pc, call);
        };
        let next_pc = decoded.next_pc();
        let registers = M::ARGUMENT_GPRS;
        let temps = [registers[1], registers[2], registers[3]];
        let (dynamic, check, done) = (self.masm.new_label(), self.masm.new_label(), self.masm.new_label());
        let program_counter = self.frame_field(self.runtime.offsets.execution_context_program_counter);
        self.masm.store_imm32(&program_counter, pc);
        let mut argument_operands = self.spare_call_operands.take();
        argument_operands.clear();
        self.load_call_operand(temps[1], CallOperand::Slot(callee))?;
        let this_operand = match call_function {
            // NB: `call` calls its `this` value with its first argument as the `this` value and the other arguments.
            Some(call_function) => {
                self.branch64_value(Condition::NotEqual, temps[1], self.boxed_object(call_function), dynamic);
                self.load_call_operand(temps[1], CallOperand::Slot(this_value))?;
                self.branch64_value(
                    Condition::NotEqual,
                    temps[1],
                    self.boxed_object(target.function),
                    dynamic,
                );
                argument_operands.extend(arguments.iter().skip(1).map(|operand| CallOperand::Slot(*operand)));
                arguments
                    .first()
                    .map_or(CallOperand::Constant(value::UNDEFINED), |operand| {
                        CallOperand::Slot(*operand)
                    })
            }
            None => {
                self.branch64_value(
                    Condition::NotEqual,
                    temps[1],
                    self.boxed_object(target.function),
                    dynamic,
                );
                argument_operands.extend(arguments.iter().map(|operand| CallOperand::Slot(*operand)));
                CallOperand::Slot(this_value)
            }
        };
        self.emit_native_call_of_generic_call(
            target,
            this_operand,
            &argument_operands,
            next_pc,
            dst,
            [dynamic, check, done],
        )?;
        self.spare_call_operands = argument_operands;
        self.emit_dynamic_js_call(executable, pc, call)?;
        self.masm.bind(done);
        Ok(())
    }

    /// The native frame call of a generic call or construct whose callee the
    /// code compared with `target`, after which the code at `dynamic`, which
    /// the caller emits next and binds `done` after, makes the call if the
    /// callee is another function.
    fn emit_native_call_of_generic_call(
        &mut self,
        target: NativeCallTarget,
        this_operand: CallOperand,
        argument_operands: &[CallOperand],
        next_pc: u32,
        dst: crate::bytecode::Operand,
        [dynamic, check, done]: [Label; 3],
    ) -> Result<(), CompileFailure> {
        let registers = M::ARGUMENT_GPRS;
        self.emit_native_frame_call(
            target,
            this_operand,
            argument_operands,
            next_pc,
            Some(dst),
            None,
            [registers[1], registers[2]],
            Some(dynamic),
            [check, done],
        )?;
        self.masm.bind(check);
        self.emit_continuation_check(next_pc, &[]);
        self.masm.jump(done);
        self.masm.bind(dynamic);
        Ok(())
    }

    /// A generic `Call` through the dynamic call path, calling the `this`
    /// value directly for `Function.prototype.call` and
    /// `Function.prototype.apply`, and the target for `Reflect.apply`.
    fn emit_dynamic_js_call(
        &mut self,
        executable: u32,
        pc: u32,
        call: Option<GenericCall>,
    ) -> Result<(), CompileFailure> {
        let decoded = self.decoded(executable, pc)?;
        if let Instruction::Call {
            dst,
            callee,
            this_value,
            arguments,
            ..
        } = decoded.instruction
            && let Some((function, intrinsic)) = call.and_then(|call| call.intrinsic)
        {
            if intrinsic == Intrinsic::FunctionPrototypeCall {
                return self.emit_js_call(executable, pc, None, Some(function));
            }
            // NB: The runtime constructs the constructor that `Reflect.construct` forwards to directly, which the
            //     call stub would leave to the builtin.
            if intrinsic == Intrinsic::ReflectConstruct {
                self.emit_frame_runtime_call_at(self.runtime.jit_call, pc);
                self.emit_continuation_check(decoded.next_pc(), &[]);
                return Ok(());
            }
            // NB: `Reflect.apply(target, receiver, list)` calls what `target.apply(receiver, list)` calls where the
            //     list is an object and the target is callable, which the code checks for it first.
            let applied = match (intrinsic, arguments) {
                (Intrinsic::FunctionPrototypeApply, &[receiver, list]) => Some((this_value, receiver, list, false)),
                (Intrinsic::ReflectApply, &[target, receiver, list]) => Some((target, receiver, list, true)),
                _ => None,
            };
            if let Some((target, receiver, list, check_target)) = applied {
                let layout = self.runtime.layout;
                let scratch = self.pinned.scratch;
                let registers = M::ARGUMENT_GPRS;
                let (value, count, array) = (registers[1], registers[2], registers[4]);
                let slow = self.masm.new_label();
                let program_counter = self.frame_field(self.runtime.offsets.execution_context_program_counter);
                self.masm.store_imm32(&program_counter, pc);
                self.load_call_operand(value, CallOperand::Slot(callee))?;
                self.branch64_value(Condition::NotEqual, value, self.boxed_object(function), slow);
                if check_target {
                    self.load_call_operand(value, CallOperand::Slot(target))?;
                    self.branch_on_tag(Condition::NotEqual, value, value::OBJECT_TAG, scratch, slow);
                    self.emit_unbox_cell(scratch, value);
                    self.branch_on_object_flags(Condition::Zero, scratch, self.runtime.object_flag_is_function, slow);
                }

                // Reading the length and elements of a packed array cannot run JS.
                // Until the stub calls the target we can still fall back to the original call.
                self.load_call_operand(value, CallOperand::Slot(list))?;
                self.unbox_object_or_branch(array, value, slow);
                self.branch_unless_elements_kind(array, ElementsKind::Packed, slow);
                self.branch_on_object_flags(Condition::Zero, array, layout.object_flag_has_magical_length, slow);
                self.masm.load32(
                    count,
                    &Address::new(array, layout.object_indexed_array_like_size as i32),
                );
                self.masm
                    .load64(array, &Address::new(array, layout.object_indexed_elements as i32));
                self.masm.branch_test64(Condition::Zero, array, u64::MAX, slow);
                self.masm.branch32_memory(
                    Condition::Below,
                    &Address::new(array, layout.indexed_elements_capacity),
                    count,
                    slow,
                );
                return self.emit_argument_list_call(
                    decoded,
                    dst,
                    (target, receiver),
                    &[],
                    Address::new(array, 0),
                    slow,
                );
            }
        }
        self.emit_js_call(executable, pc, None, None)
    }

    /// A generic `CallWithRestArguments` of an executable that makes no array for its rest parameter (see
    /// `ExecutableSnapshot::rest_parameter_is_only_forwarded`): through the call stub, with any explicit arguments
    /// followed by those of the running frame from the rest parameter on. The latter are what iterating the array
    /// gives while the realm's arrays are iterated in fast array mode (see `try_build_get_iterator()`). Otherwise, and
    /// with more arguments than `MAX_ARGUMENTS_ON_STACK`, through the runtime's call helper. Returns false, having
    /// emitted nothing, if the realm held no valid watchpoint set for that iteration when the snapshot was taken, or
    /// if the explicit arguments alone are too many.
    pub(super) fn emit_rest_arguments_call(
        &mut self,
        executable: u32,
        pc: u32,
        call: Option<GenericCall>,
    ) -> Result<bool, CompileFailure> {
        let runtime = self.runtime;
        if !self.may_iterate_arrays_in_fast_array_mode() {
            return Ok(false);
        }
        let decoded = self.decoded(executable, pc)?;
        let Instruction::CallWithRestArguments {
            dst,
            callee,
            this_value,
            rest_index,
            arguments,
            ..
        } = decoded.instruction
        else {
            return Err(CompileFailure::InvalidBytecode {
                pc,
                reason: "rest arguments call of another instruction",
            });
        };
        if arguments.len() > MAX_ARGUMENTS_ON_STACK as usize {
            return Ok(false);
        }
        let arguments_base = self.snapshot.executables[executable as usize].layout.arguments_base();
        let first_argument = self.slot_address(arguments_base + rest_index)?;
        let registers = M::ARGUMENT_GPRS;
        // NB: The count is where the call stub takes it.
        let count = registers[2];
        let slow = self.masm.new_label();

        let program_counter = self.frame_field(runtime.offsets.execution_context_program_counter);
        self.masm.store_imm32(&program_counter, pc);
        // For f.call(receiver, ...rest), pass the receiver as `this` to f. A different callee
        // needs the original arguments, including the receiver, so let the runtime make that call.
        let (target, receiver, prefix) = match (call.and_then(|call| call.intrinsic), arguments) {
            (Some((function, Intrinsic::FunctionPrototypeCall)), [receiver, prefix @ ..]) => {
                self.load_call_operand(count, CallOperand::Slot(callee))?;
                self.branch64_value(Condition::NotEqual, count, self.boxed_object(function), slow);
                (this_value, *receiver, prefix)
            }
            _ => (callee, this_value, arguments),
        };
        self.branch_unless_arrays_iterate_in_fast_array_mode(slow);

        // The arguments the frame got from the rest parameter on, if any.
        let passed_argument_count = self.frame_field(runtime.offsets.execution_context_passed_argument_count);
        self.masm.load32(count, &passed_argument_count);
        self.masm.sub64_imm(count, count, i64::from(rest_index));
        let counted = self.masm.new_label();
        self.masm.branch64_imm(Condition::GreaterThanOrEqual, count, 0, counted);
        self.masm.move_imm32(count, 0);
        self.masm.bind(counted);
        self.emit_argument_list_call(decoded, dst, (target, receiver), prefix, *first_argument, slow)?;
        Ok(true)
    }

    /// `CallForwardingArguments`: a `Call` of `Function.prototype.apply` or a `CallWithArgumentArray` whose list is the
    /// arguments object of the running frame, which the code never created. Calls the target through the call stub
    /// with the arguments of the frame. The runtime's call helper, which the stub falls back to, takes the empty value
    /// in the slot of the list for the arguments of the frame.
    pub(super) fn emit_forwarded_arguments_call(&mut self, executable: u32, pc: u32) -> Result<(), CompileFailure> {
        let decoded = self.decoded(executable, pc)?;
        let (dst, target, this_value, list, iterates_list) = match decoded.instruction {
            Instruction::Call {
                dst,
                this_value: target,
                arguments: &[this_value, list],
                ..
            } => (dst, target, this_value, list, false),
            Instruction::CallWithArgumentArray {
                dst,
                callee,
                this_value,
                arguments,
                ..
            } => (dst, callee, this_value, arguments, true),
            _ => {
                return Err(CompileFailure::InvalidBytecode {
                    pc,
                    reason: "another instruction forwards the arguments of its frame",
                });
            }
        };
        let list_slot = self.slot_address(list.raw())?;
        self.masm.move_imm64(self.pinned.scratch, value::EMPTY);
        self.masm.store64(&list_slot, self.pinned.scratch);

        if !self.makes_dynamic_calls() || (iterates_list && !self.may_iterate_arrays_in_fast_array_mode()) {
            self.emit_frame_runtime_call_at(self.runtime.jit_call, pc);
            self.emit_continuation_check(decoded.next_pc(), &[]);
            return Ok(());
        }
        let slow = self.masm.new_label();
        // NB: The iterator method of the object is the original one, which makes an iterator like those of arrays.
        if iterates_list {
            self.branch_unless_arrays_iterate_in_fast_array_mode(slow);
        }
        let passed_argument_count = self.frame_field(self.runtime.offsets.execution_context_passed_argument_count);
        self.masm.load32(M::ARGUMENT_GPRS[2], &passed_argument_count);
        let arguments_base = self.snapshot.executables[executable as usize].layout.arguments_base();
        let first_argument = self.slot_address(arguments_base)?;
        self.emit_argument_list_call(decoded, dst, (target, this_value), &[], *first_argument, slow)
    }

    /// Whether the realm had valid watchpoint sets for iterating its arrays in fast array mode when the snapshot was
    /// taken.
    fn may_iterate_arrays_in_fast_array_mode(&self) -> bool {
        self.runtime.array_iterator_next_watchpoint_set_address.is_some()
            && self.runtime.array_iterator_method_watchpoint_set_address.is_some()
    }

    /// Branches to `slow` unless the realm's arrays are iterated in fast array mode (see `try_build_get_iterator()`),
    /// for a realm that `may_iterate_arrays_in_fast_array_mode()`. Clobbers the fifth argument register.
    fn branch_unless_arrays_iterate_in_fast_array_mode(&mut self, slow: Label) {
        let scratch = self.pinned.scratch;
        let address = M::ARGUMENT_GPRS[4];
        for watchpoint_set_address in [
            self.runtime.array_iterator_next_watchpoint_set_address,
            self.runtime.array_iterator_method_watchpoint_set_address,
        ]
        .into_iter()
        .flatten()
        {
            self.masm.move_imm64(address, watchpoint_set_address);
            self.masm.load64(scratch, &Address::new(address, 0));
            self.masm.branch_test64(Condition::Zero, scratch, u64::MAX, slow);
            self.branch_unless_prototype_chain_valid(scratch, slow);
        }
    }

    /// Stores the arguments of a call on the machine stack for the call stub.
    fn store_stack_arguments(&mut self, arguments: &[Operand]) -> Result<(), CompileFailure> {
        for (index, argument) in (0u32..).zip(arguments) {
            let address = StoreAddress::outside_heap(Address::new(
                M::STACK_POINTER,
                super::checked_i32(8 * u64::from(index))?,
            ));
            self.store_call_operand(&address, CallOperand::Slot(*argument))?;
        }
        Ok(())
    }

    /// Calls `callee` with any explicit arguments followed by the values at `first_argument`.
    /// The count of the latter is in the call stub's third argument register. Larger lists go through the runtime.
    fn emit_argument_list_call(
        &mut self,
        decoded: DecodedInstruction,
        dst: Operand,
        (callee, this_value): (Operand, Operand),
        prefix: &[Operand],
        first_argument: Address,
        slow: Label,
    ) -> Result<(), CompileFailure> {
        let runtime = self.runtime;
        let registers = M::ARGUMENT_GPRS;
        let (count, index) = (registers[2], registers[3]);
        let scratch = self.pinned.scratch;
        let check = self.masm.new_label();
        let pc = decoded.pc;
        let next_pc = decoded.next_pc();
        let prefix_length = prefix.len() as u32;
        self.masm.branch64_imm(
            Condition::GreaterThan,
            count,
            i64::from(MAX_ARGUMENTS_ON_STACK - prefix_length),
            slow,
        );

        // The call stub takes the arguments on the machine stack.
        let argument_bytes = 8 * i64::from(MAX_ARGUMENTS_ON_STACK);
        self.masm.allocate_stack(argument_bytes);
        self.store_stack_arguments(prefix)?;
        let (copy, copied) = (self.masm.new_label(), self.masm.new_label());
        self.masm.move_imm32(index, 0);
        self.masm.bind(copy);
        self.masm.branch64(Condition::Equal, index, count, copied);
        self.masm.load64(
            scratch,
            &Address::indexed(first_argument.base, index, Scale::Eight, first_argument.displacement),
        );
        self.masm.store64(
            &StoreAddress::outside_heap(Address::indexed(
                M::STACK_POINTER,
                index,
                Scale::Eight,
                8 * prefix_length as i32,
            )),
            scratch,
        );
        self.masm.add64_imm(index, index, 1);
        self.masm.jump(copy);
        self.masm.bind(copied);
        if prefix_length != 0 {
            self.masm.add64_imm(count, count, i64::from(prefix_length));
        }

        self.load_call_operand(scratch, CallOperand::Slot(this_value))?;
        self.load_call_operand(registers[0], CallOperand::Slot(callee))?;
        self.masm.move64(registers[1], scratch);
        self.masm
            .move_imm64(registers[3], u64::from(pc) | (u64::from(next_pc) << 32));
        self.masm.move_imm32(registers[4], dst.raw());
        self.masm.call_absolute(runtime.dynamic_calls.call_stub);
        self.masm.add64_imm(M::STACK_POINTER, M::STACK_POINTER, argument_bytes);
        self.masm.jump(check);

        self.masm.bind(slow);
        self.emit_frame_runtime_call(runtime.jit_call, pc);
        self.masm.bind(check);
        self.emit_continuation_check(next_pc, &[]);
        Ok(())
    }

    /// A generic `CallConstruct`, `SuperCall` or `SuperCallWithForwardedArguments`:
    /// through the construct stub (see `RuntimeInfo::construct_stub`), with
    /// the constructor as its own new target for `CallConstruct` and the
    /// running frame's for super calls. `SuperCallWithForwardedArguments`
    /// passes no callee, which has the runtime prepare the construct.
    ///
    /// A `CallConstruct` whose `call` has a native constructor constructs it
    /// in a native frame like `CallNative` does, where the callee is that
    /// function (see `GenericCall`).
    pub(super) fn emit_generic_construct(
        &mut self,
        executable: u32,
        pc: u32,
        call: Option<GenericCall>,
    ) -> Result<(), CompileFailure> {
        let decoded = self.decoded(executable, pc)?;
        let next_pc = decoded.next_pc();
        let mut done = None;
        if let Instruction::CallConstruct {
            dst, callee, arguments, ..
        } = decoded.instruction
            && let Some((target, None)) = call.and_then(|call| call.native)
        {
            let (dynamic, check) = (self.masm.new_label(), self.masm.new_label());
            let program_counter = self.frame_field(self.runtime.offsets.execution_context_program_counter);
            self.masm.store_imm32(&program_counter, pc);
            let callee_register = M::ARGUMENT_GPRS[2];
            self.load_call_operand(callee_register, CallOperand::Slot(callee))?;
            self.branch64_value(
                Condition::NotEqual,
                callee_register,
                self.boxed_object(target.function),
                dynamic,
            );
            let mut argument_operands = self.spare_call_operands.take();
            argument_operands.clear();
            argument_operands.extend(arguments.iter().map(|operand| CallOperand::Slot(*operand)));
            let label = self.masm.new_label();
            self.emit_native_call_of_generic_call(
                target,
                CallOperand::Empty,
                &argument_operands,
                next_pc,
                dst,
                [dynamic, check, label],
            )?;
            self.spare_call_operands = argument_operands;
            done = Some(label);
        }
        let (dst, callee, new_target, arguments) = match decoded.instruction {
            Instruction::CallConstruct {
                dst, callee, arguments, ..
            } => (dst, CallOperand::Slot(callee), CallOperand::Slot(callee), arguments),
            Instruction::SuperCall {
                dst,
                super_constructor,
                arguments,
                ..
            } => (dst, CallOperand::Slot(super_constructor), CallOperand::Empty, arguments),
            Instruction::SuperCallWithForwardedArguments { dst, .. } => (
                dst,
                CallOperand::Constant(value::UNDEFINED),
                CallOperand::Empty,
                &[][..],
            ),
            _ => {
                return Err(CompileFailure::InvalidBytecode {
                    pc,
                    reason: "generic construct of a non-construct instruction",
                });
            }
        };
        self.emit_call_stub_call(
            callee,
            new_target,
            arguments,
            pc,
            next_pc,
            dst.raw(),
            self.runtime.construct_stub,
        )?;
        self.emit_continuation_check(next_pc, &[]);
        if let Some(done) = done {
            self.masm.bind(done);
        }
        Ok(())
    }

    /// Whether generic `Call` nodes try to call ECMAScript functions directly
    /// before taking the generic path.
    pub(super) fn makes_dynamic_calls(&self) -> bool {
        self.runtime.dynamic_calls.call_stub != 0 && self.runtime.jit_call != 0
    }

    /// Emits the `Call` instruction at `pc`: a direct call of `target` (made
    /// by the `CallDirect` node it comes with) if the callee is it, otherwise
    /// (if the runtime allows it) a direct call of any ECMAScript function
    /// the interpreter's `Call` fast path could call, with the frame layout
    /// read from the function at call time, and the generic path through
    /// `RuntimeInfo::jit_call` for everything else.
    ///
    /// A `CallDirect` node with inputs has the callee, the `this` value and the arguments in
    /// them. Other calls read their operands from the frame.
    ///
    /// With `call_function` (`Function.prototype.call`, which the code must
    /// embed), the call is made like `Function.prototype.call` does if the
    /// callee is it: the `this` value is called with the first argument as
    /// its `this` and the other arguments.
    ///
    /// A `CallDirect` node of a `GetById` or `PutById` calls the function of
    /// an accessor (see `JsCall::is_accessor_call`).
    pub(super) fn emit_js_call(
        &mut self,
        executable: u32,
        pc: u32,
        target: Option<(DirectCallTarget, NodeId)>,
        call_function: Option<CellId>,
    ) -> Result<(), CompileFailure> {
        let invalid = |reason| CompileFailure::InvalidBytecode { pc, reason };
        let decoded = self.decoded(executable, pc)?;
        let next_pc = decoded.next_pc();
        let (dst, callee, this_value, mut arguments, is_accessor_call) = match decoded.instruction {
            Instruction::Call {
                dst,
                callee,
                this_value,
                arguments,
                ..
            } => (dst, callee, this_value, arguments, false),
            Instruction::GetById { dst, base, .. } if target.is_some() => {
                (dst, Operand::from_raw(Operand::INVALID), base, &[][..], true)
            }
            // NB: A setter's result goes where nothing reads it.
            Instruction::PutById { base, .. } if target.is_some() => {
                let dst = Operand::from_raw(ACCUMULATOR_REGISTER);
                (dst, Operand::from_raw(Operand::INVALID), base, &[][..], true)
            }
            _ => return Err(invalid("direct call of another instruction")),
        };
        let runtime = self.runtime;
        if call_function.is_some() && (target.is_some() || runtime.dynamic_calls.call_stub == 0) {
            return Err(invalid("unsupported Function.prototype.call call"));
        }
        let registers = M::ARGUMENT_GPRS;

        // Where the call's operands are, and the registers the direct call
        // builds the callee's frame with: the node's temps if its operands
        // are inputs, which may be in registers or on the stack.
        let input_node = target
            .map(|(_, node)| node)
            .filter(|&node| !self.stores_operands(node) && !self.graph.node(node).inputs.is_empty());
        let site = match target {
            Some((_, node)) => self.inlined_call_site(node),
            None => None,
        };
        let mut argument_operands = self.spare_call_operands.take();
        argument_operands.clear();
        let (callee_operand, this_operand, [callee_frame, temp, aux]) = match input_node {
            Some(node) => {
                let mut inputs = self.call_operands_of_inputs(node);
                let callee = inputs.next().ok_or(invalid("direct call without callee"))?;
                let this = inputs.next().ok_or(invalid("direct call without this"))?;
                argument_operands.extend(inputs);
                if argument_operands.len() != arguments.len() && !is_accessor_call {
                    return Err(invalid("direct call with the wrong number of inputs"));
                }
                let temps = [self.temp(node, 0), self.temp(node, 1), self.temp(node, 2)];
                (callee, this, temps)
            }
            None => {
                // Function.prototype.call takes the receiver from its first argument.
                let this_operand = if call_function.is_some() {
                    if let Some((this, rest)) = arguments.split_first() {
                        arguments = rest;
                        CallOperand::Slot(*this)
                    } else {
                        CallOperand::Constant(value::UNDEFINED)
                    }
                } else {
                    CallOperand::Slot(this_value)
                };
                argument_operands.extend(arguments.iter().copied().map(CallOperand::Slot));
                // NB: The callee is loaded into the second register.
                (
                    CallOperand::Register(registers[2]),
                    this_operand,
                    [registers[1], registers[2], registers[4]],
                )
            }
        };
        let argument_count = u32::try_from(argument_operands.len()).map_err(|_| invalid("too many arguments"))?;
        let mut slow = None;
        // A call without inlined frames already checked its callee in the graph.
        let dynamic_call = (site.is_none()
            && target.is_none_or(|(target, node)| {
                target.closures || !self.callee_is_target_constant(Some(node), target.function.function)
            }))
        .then(|| {
            if runtime.dynamic_calls.call_stub == 0 {
                *slow.get_or_insert_with(|| self.masm.new_label())
            } else {
                self.masm.new_label()
            }
        });
        let mut call = JsCall {
            executable,
            pc,
            next_pc,
            dst,
            callee,
            this_value,
            arguments,
            input_node,
            is_accessor_call,
            site,
            callee_operand,
            this_operand,
            argument_operands,
            callee_frame,
            temp,
            aux,
            argument_count,
            slow,
            dynamic_call,
            leave: self.new_leave_stub(&[]),
        };

        // Stack traces show the caller at its call, which is the call of the
        // compiled function that the call is inlined in, if it is.
        let program_counter = self.frame_field(runtime.offsets.execution_context_program_counter);
        self.masm
            .store_imm32(&program_counter, call.site.as_ref().map_or(pc, |site| site.outer_pc));

        if call.input_node.is_none() {
            let callee_address = self.slot_address(callee.raw())?;
            self.masm.load64(temp, &callee_address);
            if let Some(call_function) = call_function {
                let mismatch = self.masm.new_label();
                call.slow = Some(mismatch);
                self.branch64_value(Condition::NotEqual, temp, self.boxed_object(call_function), mismatch);
                let function_address = self.slot_address(this_value.raw())?;
                self.masm.load64(temp, &function_address);
            }
        }

        let Some((target, target_node)) = target else {
            let result = self.emit_js_call_fallbacks(&call, None);
            self.spare_call_operands = call.argument_operands;
            return result;
        };
        let is_proxy_get = matches!(
            self.graph.node(target_node).op,
            Op::CallDirect { is_proxy_get: true, .. }
        );
        if is_proxy_get {
            // NB: The trap may change its arguments, so they do not say what its target was.
            let target = *call
                .argument_operands
                .first()
                .ok_or(invalid("proxy trap without arguments"))?;
            let kept_target = self.local_address(self.locals.record);
            self.store_call_operand(&kept_target, target)?;
        }
        self.emit_direct_call_frame(&mut call, target)?;
        if is_accessor_call && (call.input_node.is_none() || call.dynamic_call.is_some() || call.slow.is_some()) {
            return Err(invalid("accessor call with a slow path"));
        }
        let [callee_returned, not_returned] = self.emit_direct_call_entry(&call, target, target_node)?;
        let returned = self.masm.new_label();
        self.masm.bind(returned);
        let proxy_get = if is_proxy_get {
            Some(self.emit_proxy_get_result_check(executable, pc, decoded.instruction)?)
        } else {
            None
        };
        self.deferred_direct_calls.push(DeferredDirectCall {
            node: target_node,
            call,
            callee_returned,
            not_returned,
            returned,
            proxy_get,
        });
        Ok(())
    }

    /// After the `get` trap of a proxy for the `GetById` `instruction`
    /// returned its result (in the return register) to the code, itself or
    /// through the runtime: branches to the first of the labels it returns
    /// if the proxy's target may not allow the result, and continues at the
    /// second one, with the result in the return register.
    ///
    /// NB: This is part of the call's node. What leaves the code when it was
    ///     invalidated comes after nodes, so no result goes unchecked.
    fn emit_proxy_get_result_check(
        &mut self,
        executable: u32,
        pc: u32,
        instruction: Instruction,
    ) -> Result<[Label; 2], CompileFailure> {
        let invalid = |reason| CompileFailure::InvalidBytecode { pc, reason };
        let Instruction::GetById { property, .. } = instruction else {
            return Err(invalid("proxy trap call of another instruction"));
        };
        let names = self.snapshot.executables[executable as usize].property_key_names;
        let name = *self.snapshot[names]
            .get(property.0 as usize)
            .filter(|name| **name != 0)
            .ok_or(invalid("proxy trap call for a property without a name"))?;
        let [checked, unchecked] = [self.masm.new_label(), self.masm.new_label()];
        let record = self.locals.record;
        let arguments = M::ARGUMENT_GPRS;
        self.masm.store64(&self.local_address(record + 8), M::RETURN_GPRS[0]);
        self.masm.load64(arguments[0], &self.local_address(record));
        self.masm.move_imm64(arguments[1], name);
        self.masm.call_absolute(self.runtime.proxy_get_may_report_any_value);
        self.masm
            .branch64_imm(Condition::Equal, M::RETURN_GPRS[0], 0, unchecked);
        self.masm.load64(M::RETURN_GPRS[0], &self.local_address(record + 8));
        self.masm.bind(checked);
        // NB: What the record keeps must not outlive the call on the stack, which the garbage collector scans
        //     conservatively.
        self.masm.move_imm64(M::RETURN_GPRS[1], 0);
        self.masm.store64(&self.local_address(record), M::RETURN_GPRS[1]);
        self.masm.store64(&self.local_address(record + 8), M::RETURN_GPRS[1]);
        Ok([unchecked, checked])
    }

    /// Has the runtime check the result of the `get` trap of a proxy that
    /// `call` called, which may run code and throw.
    fn emit_full_proxy_get_result_check(
        &mut self,
        node: NodeId,
        call: &JsCall,
        [unchecked, checked]: [Label; 2],
    ) -> Result<(), CompileFailure> {
        self.masm.bind(unchecked);
        if let Some(site) = &call.site {
            self.emit_push_inlined_call_frames(site, &[]);
        }
        let record = self.locals.record;
        let arguments = M::ARGUMENT_GPRS;
        self.masm.load64(arguments[3], &self.local_address(record));
        self.masm.load64(arguments[4], &self.local_address(record + 8));
        self.emit_frame_runtime_call(self.runtime.check_proxy_get_result, call.pc);
        self.branch_unless_continuing(call.next_pc, call.leave);
        if let Some(site) = &call.site {
            self.emit_pop_inlined_call_frames(site, Some(call.dst))?;
        }
        self.emit_load_call_result(node, call.dst, call.site.as_ref())?;
        self.masm.jump(checked);
        Ok(())
    }

    pub(super) fn emit_deferred_direct_calls(&mut self) -> Result<(), CompileFailure> {
        for deferred in self.deferred_direct_calls.take() {
            self.annotate(super::CodeAnnotation::Deferred(deferred.node));
            self.emit_js_call_fallbacks(
                &deferred.call,
                Some((deferred.node, [deferred.callee_returned, deferred.not_returned])),
            )?;
            self.masm.jump(deferred.returned);
            if let Some(labels) = deferred.proxy_get {
                self.emit_full_proxy_get_result_check(deferred.node, &deferred.call, labels)?;
            }
        }
        Ok(())
    }

    /// Calls `function(VM*, ExecutionContext* frame, u32 value)` of the
    /// runtime with the running frame, like the runtime's call helper and
    /// the slow paths that run a bytecode instruction at the pc `value`.
    pub(super) fn emit_frame_runtime_call(&mut self, function: u64, value: u32) {
        let arguments = M::ARGUMENT_GPRS;
        self.masm.move64(arguments[0], self.pinned.vm);
        self.masm.move64(arguments[1], self.pinned.frame);
        self.masm.move_imm32(arguments[2], value);
        self.masm.call_absolute(function);
    }

    /// Like `emit_frame_runtime_call()` for a `function` that takes the pc of the instruction it runs, `pc`, which
    /// becomes the frame's program counter.
    pub(super) fn emit_frame_runtime_call_at(&mut self, function: u64, pc: u32) {
        let arguments = M::ARGUMENT_GPRS;
        self.masm.move64(arguments[0], self.pinned.vm);
        self.masm.move64(arguments[1], self.pinned.frame);
        self.emit_program_counter(pc, arguments[2]);
        self.masm.call_absolute(function);
    }

    /// Calls `function(VM*, ExecutionContext* frame, u32 site, u8* frame_pointer)`
    /// of the runtime, which materializes the frames of the inlined calls of
    /// call site `site` that compiled code describes from its frame pointer.
    fn emit_inlined_site_runtime_call(&mut self, function: u64, site: u32) {
        let arguments = M::ARGUMENT_GPRS;
        self.masm.move64(arguments[0], self.pinned.vm);
        self.masm.move64(arguments[1], self.pinned.frame);
        self.masm.move_imm32(arguments[2], site);
        self.masm.move64(arguments[3], M::FRAME_POINTER);
        self.masm.call_absolute(function);
    }

    /// Branches to `fail` unless `value` is a closure of the function whose
    /// shared data is `shared_data`. Clobbers `temp`.
    pub(super) fn emit_closure_check(&mut self, value: Gpr, shared_data: CellId, temp: Gpr, fail: Label) {
        let scratch = self.pinned.scratch;
        let layout = self.runtime.dynamic_calls;
        self.branch_on_tag(Condition::NotEqual, value, value::OBJECT_TAG, scratch, fail);
        self.emit_unbox_cell(temp, value);
        self.branch_on_object_flags(Condition::Zero, temp, layout.object_flag_is_ecmascript_function, fail);
        // OPTIMIZATION: The function's compressed shared data is the shared
        //               data's compressed pointer exactly when it is that
        //               shared data, so it is compared without decoding.
        self.masm.branch32_memory_cell(
            Condition::NotEqual,
            &Address::new(temp, layout.ecmascript_function_shared_data as i32),
            shared_data.compressed(),
            fail,
        );
    }

    /// Branches to the dynamic call of `call` unless its callee is `target`,
    /// or a closure of its function if the site called those.
    fn emit_direct_callee_check(&mut self, call: &JsCall, target: DirectCallTarget) -> Result<(), CompileFailure> {
        let Some(dynamic_call) = call.dynamic_call else {
            return Ok(());
        };
        let (function, aux) = (target.function, call.aux);
        let callee_register = match call.callee_operand {
            CallOperand::Register(register) => register,
            operand => {
                self.load_call_operand(aux, operand)?;
                aux
            }
        };
        if target.closures {
            self.emit_closure_check(callee_register, function.shared_data, aux, dynamic_call);
        } else {
            self.branch64_value(
                Condition::NotEqual,
                callee_register,
                self.boxed_object(function.function),
                dynamic_call,
            );
        }
        Ok(())
    }

    /// Loads the `this` value of a direct call of `function` into `call.aux`,
    /// bound like the interpreter's call fast path does it, if the function
    /// reads it.
    fn emit_direct_call_this(
        &mut self,
        call: &mut JsCall,
        function: InlinedFunctionSnapshot,
    ) -> Result<(), CompileFailure> {
        let (aux, temp, this_operand) = (call.aux, call.temp, call.this_operand);
        // Bind `this` like the interpreter's call fast path: as is for
        // strict callees, the global `this` for null and undefined in
        // sloppy ones, and objects only (the generic call boxes
        // primitives). `aux` holds it until it is stored.
        if function.uses_this {
            self.load_call_operand(aux, this_operand)?;
            if !function.strict && !call.is_accessor_call {
                let slow = *call.slow.get_or_insert_with(|| self.masm.new_label());
                let bound = self.masm.new_label();
                self.branch_on_tag(Condition::Equal, aux, value::OBJECT_TAG, temp, bound);
                self.branch_on_nullish(Condition::NotEqual, aux, slow);
                self.move_value(aux, self.boxed_object(function.global_this));
                self.masm.bind(bound);
            }
        }

        Ok(())
    }

    /// Builds the frame of a direct call of `target` on the interpreter
    /// stack, in `call.callee_frame`, after checking that the callee is the
    /// target.
    fn emit_direct_call_frame(&mut self, call: &mut JsCall, target: DirectCallTarget) -> Result<(), CompileFailure> {
        let invalid = |reason| CompileFailure::InvalidBytecode { pc: call.pc, reason };
        let runtime = self.runtime;
        let offsets = runtime.offsets;
        let (vm, frame) = (self.pinned.vm, self.pinned.frame);
        let vm_field = |offset: u32| StoreAddress::outside_heap(Address::new(vm, offset as i32));
        let slot = |index: u32| offsets.execution_context_slots + 8 * index;
        let (callee_frame, temp, aux) = (call.callee_frame, call.temp, call.aux);
        let (next_pc, dst, argument_count) = (call.next_pc, call.dst, call.argument_count);
        let environment = match target.environment {
            Some(index) => Some(
                self.snapshot[self.snapshot.executables[call.executable as usize].environment_templates]
                    .get(index as usize)
                    .copied()
                    .ok_or(invalid("direct call without its environment template"))?,
            ),
            None => None,
        };
        let function = target.function;
        let formal_count = argument_count.max(function.formal_parameter_count);
        let arguments_base = target.registers_and_locals_and_constants_count;
        let (slot_count, frame_size) =
            direct_call_frame_size(&target, argument_count, &offsets).ok_or(invalid("frame too large"))?;
        self.emit_direct_callee_check(call, target)?;
        self.emit_direct_call_this(call, function)?;
        let site = &call.site;

        // Allocate the frame on the interpreter stack.
        // NB: The callee's JIT code checks the native stack at entry, and
        //     this code checked at its entry that the interpreter stack
        //     has room for the frame.
        // NB: A call without the frames of the inlined calls it is in
        //     leaves room for them below its callee's frame.
        self.masm
            .load64(callee_frame, &vm_field(offsets.vm_interpreter_stack_top));
        if let Some(site) = &site {
            self.masm
                .add64_imm(callee_frame, callee_frame, i64::from(site.frame_bytes));
        }
        self.masm.add64_imm(temp, callee_frame, i64::from(frame_size));
        self.masm.store64(&vm_field(offsets.vm_interpreter_stack_top), temp);

        // Fill in the frame like the interpreter's call fast path: its
        // constant fields first, with placeholders for the others.
        let field = |offset: u32| StoreAddress::outside_heap(Address::new(callee_frame, offset as i32));
        let header = FrameHeader {
            function,
            executable: target.executable,
            passed_argument_count: argument_count,
            argument_count: formal_count,
            slot_count,
            return_pc: site.as_ref().map_or(next_pc, InlinedCallSite::return_pc),
            dst: dst.raw(),
            returns_to_native_caller: true,
        };
        let mut constants = self.spare_fields.take();
        constants.clear();
        self.frame_header_constants(
            &FrameHeaderConstants {
                passed_argument_count: header.passed_argument_count,
                return_pc: header.return_pc,
                dst: header.dst,
                returns_to_native_caller: header.returns_to_native_caller,
            },
            &mut constants,
        );
        let fields = target.function_fields;
        constants.extend([
            (offsets.execution_context_function, 8, Field::Cell(function.function)),
            (offsets.execution_context_executable, 8, Field::Cell(header.executable)),
            (
                offsets.execution_context_slot_count,
                4,
                Field::Bits(u64::from(header.slot_count)),
            ),
            (
                offsets.execution_context_argument_count,
                4,
                Field::Bits(u64::from(header.argument_count)),
            ),
            (
                offsets.execution_context_lexical_environment,
                8,
                Field::Cell(fields.environment),
            ),
            (offsets.execution_context_this_value, 8, Field::Value(value::EMPTY)),
            // NB: Frames get their id when the debugger first needs it.
            (offsets.execution_context_frame_id, 8, Field::Bits(0)),
            // NB: A placeholder for the field stored below (see
            //     `overwritten`).
            (offsets.execution_context_caller_frame, 8, Field::Bits(0)),
        ]);
        for register in 0..RESERVED_REGISTER_COUNT {
            constants.push((slot(register), 8, Field::Value(value::EMPTY)));
        }
        for index in argument_count..formal_count {
            constants.push((slot(arguments_base + index), 8, Field::Value(value::UNDEFINED)));
        }
        let environments = environment.is_some() || target.closures;
        let overwritten = [
            Some(offsets.execution_context_caller_frame),
            function.uses_this.then_some(offsets.execution_context_this_value),
            function.uses_this.then_some(slot(THIS_VALUE_REGISTER)),
            environments.then_some(offsets.execution_context_lexical_environment),
            target.closures.then_some(offsets.execution_context_function),
        ]
        .into_iter()
        .flatten()
        .collect::<RegisterList<u32>>();
        self.emit_constant_fields_with_vector(
            NewMemory::Frame(callee_frame),
            temp,
            &mut constants,
            M::ARGUMENT_FPRS[0],
            &overwritten,
        )?;
        self.spare_fields = constants;
        self.masm.store64(&field(offsets.execution_context_caller_frame), frame);
        if site.is_some() {
            self.emit_store_inlined_call_frame_pointer(&field(offsets.execution_context_caller_dst_raw));
        }
        if function.uses_this {
            self.masm.store64(&field(offsets.execution_context_this_value), aux);
            self.masm.store64(&field(slot(THIS_VALUE_REGISTER)), aux);
        }

        // A closure's frame has the closure and its environments.
        if target.closures {
            let callee_operand = match call.input_node {
                Some(_) => call.callee_operand,
                None => CallOperand::Slot(call.callee),
            };
            if let CallOperand::Register(callee) = callee_operand {
                self.emit_unbox_cell(aux, callee);
            } else {
                self.load_call_operand(aux, callee_operand)?;
                self.emit_unbox_cell(aux, aux);
            }
            self.masm.store64(&field(offsets.execution_context_function), aux);
            self.emit_load_compressed_cell(temp, &Address::new(aux, offsets.ecmascript_function_environment as i32));
            self.masm
                .store64(&field(offsets.execution_context_lexical_environment), temp);
        }

        for (index, argument) in (0..).zip(&call.argument_operands) {
            let destination = StoreAddress::outside_heap(Address::new(
                callee_frame,
                super::checked_i32(u64::from(slot(arguments_base + index)))?,
            ));
            self.store_call_operand(&destination, *argument)?;
        }

        if let Some(template) = &environment {
            let room_below = site.as_ref().map_or(0, |site| site.frame_bytes);
            let slow = *call.slow.get_or_insert_with(|| self.masm.new_label());
            self.emit_call_environment(template, callee_frame, room_below, temp, aux, slow)?;
        }
        Ok(())
    }

    /// Enters the callee of a direct call through its executable's call
    /// entry, and pops its frame where it returned. Returns the label where
    /// it returned, before its frame is popped, and the one for the runtime
    /// to finish a call whose frame still runs.
    fn emit_direct_call_entry(
        &mut self,
        call: &JsCall,
        target: DirectCallTarget,
        target_node: NodeId,
    ) -> Result<[Label; 2], CompileFailure> {
        let invalid = |reason| CompileFailure::InvalidBytecode { pc: call.pc, reason };
        let runtime = self.runtime;
        let offsets = runtime.offsets;
        let registers = M::ARGUMENT_GPRS;
        let other = registers[3];
        let (vm, frame) = (self.pinned.vm, self.pinned.frame);
        let vm_field = |offset: u32| StoreAddress::outside_heap(Address::new(vm, offset as i32));
        let (site, next_pc, dst) = (&call.site, call.next_pc, call.dst);
        let (callee_frame, argument_count) = (call.callee_frame, call.argument_count);
        let program_counter = self.frame_field(offsets.execution_context_program_counter);
        // Enter the callee through its executable's call entry, with its
        // frame (in callee_frame) as the second argument: its JIT code, which
        // makes the frame the running one when something else may see it
        // (see `Op::PublishFrame`), or else (also while a debugger is
        // attached) an entry that has the interpreter run the frame. Operands
        // that are inputs are no longer needed, so the argument registers
        // are free.
        self.masm.move64(registers[1], callee_frame);
        self.masm.move_imm64(other, target.entry);
        let entry = registers[5];
        self.masm.load64(entry, &Address::new(other, 0));
        self.masm.move64(registers[0], vm);
        self.masm.call_register(entry);

        // The callee returned: pop its frame like the interpreter's Return.
        let [value_register, status] = [M::RETURN_GPRS[0], M::RETURN_GPRS[1]];
        let [callee_returned, not_returned] = [self.masm.new_label(), self.masm.new_label()];
        self.masm
            .branch64_imm(Condition::NotEqual, status, JitStatus::Returned as i64, not_returned);
        self.masm.bind(callee_returned);
        // NB: JIT code never returns the empty value. Calls with an output
        //     have it there, in the return register, and calls without one
        //     leave it in their destination slot like the interpreter.
        let has_output = self.graph.node(target_node).repr.is_some();
        if site.is_none() && !has_output {
            let destination = self.slot_address(dst.raw())?;
            self.masm.store64(&destination, value_register);
            self.masm.store_imm32(&program_counter, next_pc);
        }
        // NB: The callee's frame is the top one on the interpreter stack.
        let (_, frame_size) =
            direct_call_frame_size(&target, argument_count, &offsets).ok_or(invalid("frame too large"))?;
        let pushed_bytes = i64::from(frame_size) + site.as_ref().map_or(0, |site| i64::from(site.frame_bytes));
        let pushed_bytes = i32::try_from(pushed_bytes).map_err(|_| invalid("frame too large"))?;
        self.masm
            .add64_to_memory_imm(&vm_field(offsets.vm_interpreter_stack_top), -pushed_bytes);
        self.masm
            .store64(&vm_field(offsets.vm_running_execution_context), frame);
        Ok([callee_returned, not_returned])
    }

    /// Emit only the generic paths the call can take. Direct calls also
    /// come here to finish a callee that left compiled code.
    fn emit_js_call_fallbacks(
        &mut self,
        call: &JsCall,
        direct: Option<(NodeId, [Label; 2])>,
    ) -> Result<(), CompileFailure> {
        let runtime = self.runtime;
        let call_stub = runtime.dynamic_calls.call_stub;
        let (site, pc, next_pc, dst) = (&call.site, call.pc, call.next_pc, call.dst);
        let (callee_operand, this_operand) = (call.callee_operand, call.this_operand);
        let (callee, this_value, arguments) = (call.callee, call.this_value, &call.arguments);
        let argument_operands = &call.argument_operands;

        let check = self.masm.new_label();
        if let Some((_, [callee_returned, not_returned])) = direct {
            self.masm.bind(not_returned);
            let registers = M::ARGUMENT_GPRS;
            self.masm.move64(registers[3], M::RETURN_GPRS[1]);
            if let Some(site) = site {
                // The runtime materializes the inlined frames below the callee
                // only if it throws. Otherwise the code goes on as if the
                // callee's code had returned.
                self.masm.move64(registers[4], registers[3]);
                self.emit_inlined_site_runtime_call(runtime.finish_inlined_direct_call, site.index);
                self.masm.branch64_imm(
                    Condition::Equal,
                    M::RETURN_GPRS[1],
                    JitStatus::Returned as i64,
                    callee_returned,
                );
            } else {
                self.emit_frame_runtime_call(runtime.finish_direct_call, pc);
            }
            if call.dynamic_call.is_some() || call.slow.is_some() {
                self.masm.jump(check);
            }
        }
        // The generic call, which the call stub also falls back to, reads
        // its operands from the frame.
        let operand_slots = || {
            [(callee, callee_operand), (this_value, this_operand)]
                .into_iter()
                .chain(arguments.iter().copied().zip(argument_operands.iter().copied()))
                .filter(|_| call.input_node.is_some())
        };
        let store_operands = |codegen: &mut Self| -> Result<(), CompileFailure> {
            for (operand, source) in operand_slots() {
                let address = codegen.slot_address(operand.raw())?;
                codegen.store_call_operand(&address, source)?;
            }
            Ok(())
        };

        let prepare_call = |codegen: &mut Self, label| {
            codegen.masm.bind(label);
            if let Some(site) = site {
                let node = call
                    .input_node
                    .expect("calls without inlined frames take their operands as inputs");
                let inputs = registers_of(codegen.call_operands_of_inputs(node));
                codegen.emit_push_inlined_call_frames(site, &inputs);
            }
            store_operands(codegen)
        };
        if let Some(dynamic_call) = call.dynamic_call
            && call_stub != 0
        {
            prepare_call(self, dynamic_call)?;
            // The stub moves the stack pointer before reading its operands. Use the frame slots prepare_call
            // just filled, since spill slots and the saved root frame are relative to the old stack pointer.
            let (callee, this) = if call.input_node.is_some() {
                (CallOperand::Slot(callee), CallOperand::Slot(this_value))
            } else {
                (callee_operand, this_operand)
            };
            self.emit_call_stub_call(callee, this, arguments, pc, next_pc, dst.raw(), call_stub)?;
            if call.slow.is_some() {
                self.masm.jump(check);
            }
        }
        if let Some(slow) = call.slow {
            prepare_call(self, slow)?;
            self.emit_frame_runtime_call(runtime.jit_call, pc);
        }
        self.masm.bind(check);
        self.branch_unless_continuing(next_pc, call.leave);
        if let Some(site) = &site {
            self.emit_pop_inlined_call_frames(site, Some(dst))?;
        }
        if let Some((target_node, _)) = direct {
            self.emit_load_call_result(target_node, dst, site.as_ref())?;
        }
        Ok(())
    }

    /// The inlined call site of a direct, native or native accessor call
    /// `node` that runs without the frames of the inlined calls it is in
    /// (see `Op::CallDirect`), whose `SiteKind::Call` site describes them.
    fn inlined_call_site(&mut self, node: NodeId) -> Option<InlinedCallSite> {
        let frame_bytes = match self.graph.node(node).op {
            Op::CallDirect {
                inlined_frame_bytes, ..
            }
            | Op::CallNative {
                inlined_frame_bytes, ..
            }
            | Op::CallNativeAccessor {
                inlined_frame_bytes, ..
            } if inlined_frame_bytes != 0 => inlined_frame_bytes,
            _ => return None,
        };
        let frame_state = self.graph.node(node).frame_state.expect("calls have a frame state");
        let depth = self.graph.frame_state_chain(frame_state).count() - 1;
        let outer = self
            .graph
            .frame_state_chain(frame_state)
            .last()
            .expect("a frame state chain has a frame state");
        let index = u32::try_from(self.sites.len()).expect("site count fits in u32");
        self.sites.push((node, SiteKind::Call));
        Some(InlinedCallSite {
            index,
            outer_pc: self.graph.frame_state(outer).pc,
            frame_bytes,
            depth,
        })
    }

    /// Materializes the frames of the inlined calls a call without them is
    /// in, with the runtime, for its generic paths: on top of the
    /// interpreter stack, the innermost one running and in the frame
    /// register. Keeps `inputs`.
    fn emit_push_inlined_call_frames(&mut self, site: &InlinedCallSite, inputs: &[Gpr]) {
        let saved =
            |codegen: &Self, register: Gpr| codegen.local_address(codegen.locals.dump + 8 * u32::from(register.0));
        for register in inputs {
            let address = saved(self, *register);
            self.masm.store64(&address, *register);
        }
        self.emit_inlined_site_runtime_call(self.runtime.push_inlined_call_frames, site.index);
        self.masm.move64(self.pinned.frame, M::RETURN_GPRS[0]);
        for register in inputs {
            let address = saved(self, *register);
            self.masm.load64(*register, &address);
        }
    }

    /// Stores the low half of the frame pointer at `address`, the
    /// destination of the callee frame of a call without the frames of the
    /// inlined calls it is in, where stack walks find the values of those
    /// frames (see `INLINED_CALL_SITE_BIT`).
    fn emit_store_inlined_call_frame_pointer(&mut self, address: &StoreAddress) {
        self.masm.store32(address, M::FRAME_POINTER);
    }

    /// After the slow paths of a call without the frames of the inlined
    /// calls it is in, which ran in those frames: puts the result the call
    /// left in their innermost one at `dst` (undefined without one) in the
    /// call's output and pops them.
    fn emit_pop_inlined_call_frames(
        &mut self,
        site: &InlinedCallSite,
        dst: Option<crate::bytecode::Operand>,
    ) -> Result<(), CompileFailure> {
        self.masm.load64(
            self.pinned.frame,
            &Address::new(self.pinned.vm, self.runtime.offsets.vm_running_execution_context as i32),
        );
        match dst {
            Some(dst) => {
                let destination = self.slot_address(dst.raw())?;
                self.masm.load64(M::RETURN_GPRS[0], &destination);
            }
            None => self.masm.move_imm64(M::RETURN_GPRS[0], value::UNDEFINED),
        }
        self.emit_pop_inline_frames(site.depth);
        Ok(())
    }

    /// Allocates the function environment of a direct call from `template`
    /// and makes it the lexical and variable environment of the callee's
    /// frame (in `callee_frame`), whose `this` value is bound already. If it
    /// cannot allocate inline, frees the frame again and branches to `slow`.
    /// Clobbers `temp`, `cell` and the scratch register.
    fn emit_call_environment(
        &mut self,
        template: &EnvironmentTemplateSnapshot,
        callee_frame: Gpr,
        room_below: u32,
        temp: Gpr,
        cell: Gpr,
        slow: Label,
    ) -> Result<(), CompileFailure> {
        let offsets = self.runtime.offsets;
        let at = |base: Gpr, offset: u32| Address::new(base, offset as i32);
        let template_bytes = 8 * template.words.len() as u64;
        if template.allocator == 0
            || template_bytes > u64::from(template.cell_size)
            || u64::from(template.binding_values_offset) + 8 > template_bytes
            || (template.binds_this && u64::from(template.this_value_offset) + 8 > template_bytes)
        {
            return Err(CompileFailure::CodeGeneration);
        }
        let no_room = self.masm.new_label();
        let allocated = self.masm.new_label();
        self.emit_check_heap_threshold(template.cell_size, temp, cell, no_room);
        let new_cell = self.emit_pop_free_list(template.allocator, cell, temp, no_room);
        self.emit_count_allocation(template.cell_size, temp, false);

        let overwritten = [
            Some(template.binding_values_offset),
            template.binds_this.then_some(template.this_value_offset),
        ];
        let mut fields = self.spare_fields.take();
        fields.clear();
        fields.extend(
            (0u32..)
                .zip(&self.snapshot[template.words])
                .map(|(index, word)| (8 * index, 8, Field::Bits(*word)))
                .filter(|(offset, _, _)| !overwritten.contains(&Some(*offset))),
        );
        super::allocation::hold_image_slots(&mut fields, &self.snapshot[template.slots])?;
        self.emit_constant_fields_with_vector(NewMemory::Cell(new_cell), temp, &mut fields, M::ARGUMENT_FPRS[0], &[])?;
        self.spare_fields = fields;
        if template.inline_values_offset != 0 {
            self.masm
                .load_effective_address(temp, &Address::new(cell, template.inline_values_offset as i32));
            self.masm
                .store64(&new_cell.at(template.binding_values_offset as i32), temp);
        } else {
            self.masm
                .store_imm64(&new_cell.at(template.binding_values_offset as i32), 0);
        }
        if template.binds_this {
            self.masm
                .load64(temp, &at(callee_frame, offsets.execution_context_this_value));
            self.masm.store64(&new_cell.at(template.this_value_offset as i32), temp);
        }
        self.masm.store64(
            &StoreAddress::outside_heap(at(callee_frame, offsets.execution_context_lexical_environment)),
            cell,
        );
        self.masm.store64(
            &StoreAddress::outside_heap(at(callee_frame, offsets.execution_context_variable_environment)),
            cell,
        );
        self.masm.jump(allocated);

        // NB: The callee's frame is the top of the interpreter stack, above
        //     the room it may leave for frames of inlined calls.
        self.masm.bind(no_room);
        if room_below != 0 {
            self.masm.sub64_imm(callee_frame, callee_frame, i64::from(room_below));
        }
        self.masm.store64(
            &StoreAddress::outside_heap(Address::new(self.pinned.vm, offsets.vm_interpreter_stack_top as i32)),
            callee_frame,
        );
        self.masm.jump(slow);
        self.masm.bind(allocated);
        Ok(())
    }

    /// Where a direct or native call finds each of its tagged inputs.
    fn call_operands_of_inputs(&self, node: NodeId) -> impl Iterator<Item = CallOperand> {
        (0..self.graph.node(node).inputs.len()).map(move |index| match self.allocation.inputs(node)[index] {
            Location::Register(_) => CallOperand::Register(self.input(node, index)),
            Location::Constant(value, _) => CallOperand::Constant(value),
            Location::Stack(slot) => CallOperand::Spill(slot),
            Location::Frame(slot) => CallOperand::FrameHome(slot),
        })
    }

    /// Loads the value of a call operand into `dst`.
    fn load_call_operand(&mut self, dst: Gpr, operand: CallOperand) -> Result<(), CompileFailure> {
        match operand {
            CallOperand::Slot(operand) => {
                let address = self.slot_address(operand.raw())?;
                self.masm.load64(dst, &address);
            }
            CallOperand::Spill(slot) => self.masm.load64(dst, &self.spill_address(slot)),
            CallOperand::FrameHome(slot) => self.emit_load_frame_home(dst, slot),
            CallOperand::Register(register) => self.masm.move64(dst, register),
            CallOperand::Constant(value) => self.move_value(dst, value),
            CallOperand::Empty => self.masm.move_imm64(dst, value::EMPTY),
        }
        Ok(())
    }

    /// Stores the value of a call operand at `address`. Uses the scratch
    /// register unless the operand is in a register.
    fn store_call_operand(&mut self, address: &StoreAddress, operand: CallOperand) -> Result<(), CompileFailure> {
        let register = match operand {
            CallOperand::Register(register) => register,
            _ => {
                let scratch = self.pinned.scratch;
                self.load_call_operand(scratch, operand)?;
                scratch
            }
        };
        self.masm.store64(address, register);
        Ok(())
    }

    /// Calls the call stub (see `call_stub.rs`) for the call at `pc` of
    /// `callee`, with `this` and `arguments`, which it stores on the machine
    /// stack for the stub. Leaves the stub's control word in the first
    /// return register.
    #[allow(clippy::too_many_arguments)]
    fn emit_call_stub_call(
        &mut self,
        callee: CallOperand,
        this: CallOperand,
        arguments: &[Operand],
        pc: u32,
        next_pc: u32,
        dst: u32,
        stub: u64,
    ) -> Result<(), CompileFailure> {
        let registers = M::ARGUMENT_GPRS;
        let scratch = self.pinned.scratch;
        let argument_count = u32::try_from(arguments.len()).map_err(|_| CompileFailure::InvalidBytecode {
            pc,
            reason: "too many arguments",
        })?;
        let argument_bytes = (8 * i64::from(argument_count) + 15) & !15;
        if argument_bytes != 0 {
            self.masm.allocate_stack(argument_bytes);
        }
        self.store_stack_arguments(arguments)?;
        // NB: Operands may be in the argument registers, so the callee
        //     moves after `this` is safe in the scratch register.
        self.load_call_operand(scratch, this)?;
        self.load_call_operand(registers[0], callee)?;
        self.masm.move64(registers[1], scratch);
        self.masm.move_imm32(registers[2], argument_count);
        self.masm
            .move_imm64(registers[3], u64::from(pc) | (u64::from(next_pc) << 32));
        self.masm.move_imm32(registers[4], dst);
        self.masm.call_absolute(stub);
        if argument_bytes != 0 {
            self.masm.add64_imm(M::STACK_POINTER, M::STACK_POINTER, argument_bytes);
        }
        Ok(())
    }

    /// The call that a `CallSlowPath` node makes, with the values of its inputs, which are the callee, the `this` value
    /// and the arguments for a `Call`. Its inputs in registers are where `registers` says.
    ///
    /// The generic path reads the operands of the call from the frame, and the call stub takes them in registers and at
    /// the bottom of the machine frame (see `lowering_info::Record::CallArguments`), so a call through the stub puts
    /// each value in both places.
    pub(super) fn emit_js_call_on_values(
        &mut self,
        node: NodeId,
        opcode: OpCode,
        executable: u32,
        pc: u32,
        operands: &[u32],
        registers: &super::InputRegisters,
    ) -> Result<(), CompileFailure> {
        let call = self.generic_call_of(node);
        let calls_stub = opcode == OpCode::Call
            && self.makes_dynamic_calls()
            && call.is_none_or(|call| {
                let GenericCall { native, intrinsic } = self.graph.generic_calls[call as usize];
                native.is_none() && intrinsic.is_none()
            });
        if !calls_stub {
            self.emit_store_operand_inputs(node, operands, registers)?;
            self.emit_generic(opcode, executable, pc, call)?;
            return Ok(());
        }
        let decoded = self.decoded(executable, pc)?;
        let Instruction::Call { dst, .. } = decoded.instruction else {
            unreachable!("the instruction of a `Call` node is a `Call`");
        };
        let next_pc = decoded.next_pc();
        let [
            callee_register,
            this_register,
            count_register,
            pcs_register,
            dst_register,
            ..,
        ] = *M::ARGUMENT_GPRS
        else {
            unreachable!("the call stub takes five arguments in registers");
        };
        let scratch = self.pinned.scratch;
        let argument_count = operands.len() as u32 - 2;
        for (index, operand) in operands.iter().enumerate() {
            let register = match index {
                0 => callee_register,
                1 => this_register,
                _ => scratch,
            };
            self.load_input(register, node, index, registers);
            if !self.input_is_in_slot(node, index, *operand) {
                let slot = self.slot_address(*operand)?;
                self.masm.store64(&slot, register);
            }
            if index >= 2 {
                let argument = self.local_address(8 * (index as u32 - 2));
                self.masm.store64(&argument, register);
            }
        }
        self.masm.move_imm32(count_register, argument_count);
        self.masm
            .move_imm64(pcs_register, u64::from(pc) | (u64::from(next_pc) << 32));
        self.masm.move_imm32(dst_register, dst.raw());
        self.masm.call_absolute(self.runtime.dynamic_calls.call_stub);
        self.emit_continuation_check(next_pc, &[]);
        Ok(())
    }

    /// Takes `slow` if the native stack is nearly exhausted, since a callee's
    /// JIT code runs on it.
    pub(super) fn emit_native_stack_check(&mut self, slow: Label) {
        let limit = Address::new(self.pinned.vm, self.runtime.offsets.vm_jit_native_stack_limit as i32);
        self.masm.branch_if_stack_pointer_below(&limit, slow);
    }

    /// `CallNative`: calls the native function a `Call` instruction saw
    /// the way the interpreter's `Call` fast path does: in a lightweight frame
    /// without an executable, linked to the calling frame, whose slots are
    /// the arguments. Other callees take the generic path. For a
    /// `CallConstruct` instruction, the frame has no `this` value and the
    /// entry constructs the function (see `NativeCallTarget`).
    ///
    /// With inputs, build the frame in the node's temps, with the callee,
    /// receiver and arguments where the allocator left them. Calls that
    /// published frames read the operands back from them, like nodes without
    /// inputs.
    pub(super) fn emit_call_native(
        &mut self,
        node: NodeId,
        executable: u32,
        pc: u32,
        input_registers: &super::InputRegisters,
    ) -> Result<(), CompileFailure> {
        let invalid = |reason| CompileFailure::InvalidBytecode { pc, reason };
        let decoded = self.decoded(executable, pc)?;
        let next_pc = decoded.next_pc();
        let (dst, callee, this_value, arguments) = match decoded.instruction {
            Instruction::Call {
                dst,
                callee,
                this_value,
                arguments,
                ..
            } => (dst, callee, Some(this_value), arguments),
            Instruction::CallConstruct {
                dst, callee, arguments, ..
            } => (dst, callee, None, arguments),
            _ => return Err(invalid("native call of a non-call instruction")),
        };
        // NB: The inputs of a construct have no `this` value.
        let first_argument_input = if this_value.is_some() { 2 } else { 1 };
        let Op::CallNative {
            through_call, target, ..
        } = self.graph.node(node).op
        else {
            return Err(invalid("native call of another node"));
        };
        let target: NativeCallTarget = *self
            .graph
            .native_call_targets
            .get(target as usize)
            .ok_or(invalid("native call of a missing target"))?;
        let runtime = self.runtime;
        let offsets = runtime.offsets;
        let registers = M::ARGUMENT_GPRS;

        if self.stores_operands(node) {
            let mut stored_operands = self.spare_operands.take();
            stored_operands.clear();
            crate::builder::js_call_operands(decoded.instruction)
                .for_each_input(|operand| stored_operands.push(operand));
            self.emit_store_operand_inputs(node, &stored_operands, input_registers)?;
            self.spare_operands = stored_operands;
        }
        let operands = core::iter::once(callee)
            .chain(this_value)
            .chain(arguments.iter().copied());
        let mut inputs = self.spare_call_operands.take();
        inputs.clear();
        let from_slots = self.stores_operands(node) || self.graph.node(node).inputs.is_empty();
        let temps = if from_slots {
            inputs.extend(operands.clone().map(CallOperand::Slot));
            [registers[1], registers[2]]
        } else {
            let count = self.graph.node(node).inputs.len();
            if count != first_argument_input + arguments.len() {
                return Err(invalid("native call with the wrong number of inputs"));
            }
            inputs.extend(self.call_operands_of_inputs(node));
            [self.temp(node, 0), self.temp(node, 1)]
        };
        let (callee_operand, this_operand, argument_operands) = if through_call {
            if from_slots || this_value.is_none() {
                return Err(invalid("native call through call without inputs"));
            }
            // NB: `call` calls its `this` value with its first argument as
            //     the `this` value and the other arguments.
            (
                inputs[1],
                inputs
                    .get(2)
                    .copied()
                    .unwrap_or(CallOperand::Constant(value::UNDEFINED)),
                inputs.get(3..).unwrap_or_default(),
            )
        } else {
            (
                inputs[0],
                this_value.map_or(CallOperand::Empty, |_| inputs[1]),
                &inputs[first_argument_input..],
            )
        };

        let site = self.inlined_call_site(node);
        let slow = self.masm.new_label();
        let check = self.masm.new_label();
        let done = self.masm.new_label();

        // Stack traces show the caller at its call, which is the call of the
        // compiled function that the call is inlined in, if it is.
        let program_counter = self.frame_field(offsets.execution_context_program_counter);
        self.masm
            .store_imm32(&program_counter, site.as_ref().map_or(pc, |site| site.outer_pc));

        // A call without inlined frames or through Function.prototype.call
        // has already checked its target in the graph.
        if site.is_none() && !through_call && !self.input_is_constant_function(node, 0, target.function) {
            let callee_register = match callee_operand {
                CallOperand::Register(register) => register,
                _ => {
                    self.load_call_operand(temps[1], callee_operand)?;
                    temps[1]
                }
            };
            self.branch64_value(
                Condition::NotEqual,
                callee_register,
                self.boxed_object(target.function),
                slow,
            );
        }

        self.emit_native_frame_call(
            target,
            this_operand,
            argument_operands,
            next_pc,
            Some(dst),
            site.as_ref(),
            temps,
            Some(slow),
            [check, done],
        )?;

        // The generic call reads its operands from the frame.
        self.masm.bind(slow);
        if let Some(site) = &site {
            self.emit_push_inlined_call_frames(site, &registers_of(inputs.iter().copied()));
        }
        if !from_slots {
            for (operand, source) in operands.zip(inputs.iter().copied()) {
                let address = self.slot_address(operand.raw())?;
                self.store_call_operand(&address, source)?;
            }
        }
        self.spare_call_operands = inputs;
        self.emit_frame_runtime_call(runtime.jit_call, pc);
        self.masm.bind(check);
        self.emit_continuation_check(next_pc, &[]);
        if let Some(site) = &site {
            self.emit_pop_inlined_call_frames(site, Some(dst))?;
        }
        self.masm.bind(done);
        self.emit_load_call_result(node, dst, site.as_ref())
    }

    /// `CallNativeAccessor`: calls the raw native getter or setter that the
    /// checks before the node established the property has, like
    /// `CallNative` calls its target, with input 0 as the `this` value and
    /// input 1 as the setter's argument. The value is the getter's result
    /// (for the setter, its result too), in the return register.
    pub(super) fn emit_call_native_accessor(
        &mut self,
        node: NodeId,
        executable: u32,
        pc: u32,
        part: AccessorPart,
        target: NativeCallTarget,
    ) -> Result<(), CompileFailure> {
        let invalid = |reason| CompileFailure::InvalidBytecode { pc, reason };
        let decoded = self.decoded(executable, pc)?;
        let next_pc = decoded.next_pc();
        let (dst, argument) = match (part, decoded.instruction) {
            (
                AccessorPart::Getter,
                Instruction::GetById { dst, .. }
                | Instruction::GetLength { dst, .. }
                | Instruction::GetByValue { dst, .. },
            ) => (Some(dst), None),
            (AccessorPart::Setter, Instruction::PutById { .. }) => {
                (None, Some(CallOperand::Register(self.input(node, 1))))
            }
            _ => return Err(invalid("native accessor call of another instruction")),
        };
        let this_operand = CallOperand::Register(self.input(node, 0));
        let temps = [self.temp(node, 0), self.temp(node, 1), self.temp(node, 2)];
        let check = self.masm.new_label();
        let done = self.masm.new_label();

        if let (AccessorPart::Getter, Some(descriptor)) = (part, target.direct_getter) {
            let call = self.masm.new_label();
            let [receiver, implementation, temp] = temps;
            self.emit_unbox_cell(receiver, self.input(node, 0));
            // The return register may still hold an input of the fallback call.
            self.emit_boxed_getter(receiver, descriptor, implementation, temp, call);
            self.masm.move64(M::RETURN_GPRS[0], temp);
            self.masm.jump(done);
            self.masm.bind(call);
        }

        let site = self.inlined_call_site(node);

        // Stack traces show the caller at its access, which is the call of
        // the compiled function that the access is inlined in, if it is.
        let program_counter = self.frame_field(self.runtime.offsets.execution_context_program_counter);
        self.masm
            .store_imm32(&program_counter, site.as_ref().map_or(pc, |site| site.outer_pc));

        // NB: The result stays in the return register. Needs no native stack
        //     check: the prologue made the same check, with the stack pointer
        //     the code keeps until its epilogue.
        self.emit_native_frame_call(
            target,
            this_operand,
            argument.as_slice(),
            next_pc,
            None,
            site.as_ref(),
            [temps[0], temps[1]],
            None,
            [check, done],
        )?;

        // NB: A function that threw continues at the next instruction only
        //     if the frame does, where the getter's destination has its value.
        //     At an inlined call site, that frame is the innermost of the
        //     frames the runtime materialized for the exception.
        self.masm.bind(check);
        self.emit_continuation_check(next_pc, &[]);
        if let Some(site) = &site {
            self.emit_pop_inlined_call_frames(site, dst)?;
        } else if let Some(dst) = dst {
            let address = self.slot_address(dst.raw())?;
            self.masm.load64(M::RETURN_GPRS[0], &address);
        } else {
            self.masm.move_imm64(M::RETURN_GPRS[0], value::UNDEFINED);
        }
        self.masm.bind(done);
        Ok(())
    }

    /// Calls a raw native function the way the interpreter's `Call` fast
    /// path does: in a lightweight frame without an executable, linked to the
    /// calling frame, whose slots are the arguments, built in `temps`. Jumps
    /// to `slow` (before anything observable happened) if there is one and
    /// the native stack is too full (the code checked at entry that the
    /// interpreter stack has room), to `check` once the runtime unwound the
    /// frame of a function that threw, and to `done` once the result is in
    /// `dst`, or for a call at an inlined call `site` or without `dst`, in
    /// the return register.
    #[allow(clippy::too_many_arguments)]
    fn emit_native_frame_call(
        &mut self,
        target: NativeCallTarget,
        this_operand: CallOperand,
        arguments: &[CallOperand],
        next_pc: u32,
        dst: Option<crate::bytecode::Operand>,
        site: Option<&InlinedCallSite>,
        [native_frame, temp]: [Gpr; 2],
        slow: Option<Label>,
        [check, done]: [Label; 2],
    ) -> Result<(), CompileFailure> {
        // NB: Without an entry, the function is one JIT code cannot call itself.
        let entry = target
            .entry
            .ok_or(CompileFailure::MissingRuntimeHelper { opcode: None })?;
        let runtime = self.runtime;
        let offsets = runtime.offsets;
        let argument_count = u32::try_from(arguments.len()).map_err(|_| CompileFailure::InvalidBytecode {
            pc: next_pc,
            reason: "too many arguments",
        })?;
        let frame_size =
            super::checked_i32(u64::from(offsets.execution_context_slots) + 8 * u64::from(argument_count))?;

        let registers = M::ARGUMENT_GPRS;
        let scratch = self.pinned.scratch;
        let vm = self.pinned.vm;
        let frame = self.pinned.frame;
        let vm_field = |offset: u32| StoreAddress::outside_heap(Address::new(vm, offset as i32));
        let frame_field = |offset: u32| StoreAddress::outside_heap(Address::new(frame, offset as i32));
        let field = |offset: u32| StoreAddress::outside_heap(Address::new(native_frame, offset as i32));

        // The native function runs on this native stack, so take the generic
        // path (which throws) if it is nearly exhausted.
        if let Some(slow) = slow {
            self.emit_native_stack_check(slow);
        }

        // Allocate the frame on the interpreter stack, above room for the
        // frames of the inlined calls at an inlined call site.
        // NB: This code checked at its entry that the interpreter stack has
        //     room for the frame.
        self.masm
            .load64(native_frame, &vm_field(offsets.vm_interpreter_stack_top));
        if let Some(site) = site {
            self.masm
                .add64_imm(native_frame, native_frame, i64::from(site.frame_bytes));
        }
        self.masm.add64_imm(temp, native_frame, i64::from(frame_size));
        self.masm.store64(&vm_field(offsets.vm_interpreter_stack_top), temp);

        // Fill in the frame like the interpreter's call fast path.
        self.masm
            .load64(temp, &frame_field(offsets.execution_context_lexical_environment));
        self.masm
            .store64(&field(offsets.execution_context_lexical_environment), temp);
        self.store_call_operand(&field(offsets.execution_context_this_value), this_operand)?;
        // NB: Frames get their id when the debugger first needs it.
        self.masm.store_imm64(&field(offsets.execution_context_frame_id), 0);
        self.masm.store64(&field(offsets.execution_context_caller_frame), frame);
        let mut constants = self.spare_fields.take();
        constants.clear();
        constants.extend(self.new_frame_constants(false));
        constants.extend([
            (offsets.execution_context_executable, 8, Field::Cell(CellId::NULL)),
            (
                offsets.execution_context_slot_count,
                4,
                Field::Bits(u64::from(argument_count)),
            ),
            (
                offsets.execution_context_argument_count,
                4,
                Field::Bits(u64::from(argument_count)),
            ),
            (
                offsets.execution_context_passed_argument_count,
                4,
                Field::Bits(u64::from(argument_count)),
            ),
            (
                offsets.execution_context_caller_return_pc,
                4,
                Field::Bits(u64::from(site.map_or(next_pc, InlinedCallSite::return_pc))),
            ),
            (
                offsets.execution_context_caller_dst_raw,
                4,
                Field::Bits(u64::from(dst.map_or(Operand::INVALID, |dst| dst.raw()))),
            ),
        ]);
        constants.push((offsets.execution_context_function, 8, Field::Cell(target.function)));
        // NB: The frame keeps the realm of this code, which the runtime makes
        //     current again when it unwinds the frame of a function that
        //     threw.
        constants.push((
            offsets.execution_context_realm_without_function,
            8,
            Field::Cell(runtime.realm),
        ));
        self.emit_constant_fields(NewMemory::Frame(native_frame), temp, &mut constants)?;
        self.spare_fields = constants;
        if site.is_some() {
            self.emit_store_inlined_call_frame_pointer(&field(offsets.execution_context_caller_dst_raw));
        }
        for (index, argument) in (0u32..).zip(arguments) {
            let destination = StoreAddress::outside_heap(Address::new(
                native_frame,
                super::checked_i32(u64::from(offsets.execution_context_slots) + 8 * u64::from(index))?,
            ));
            self.store_call_operand(&destination, *argument)?;
        }
        self.masm
            .store64(&vm_field(offsets.vm_running_execution_context), native_frame);
        // A function of another realm runs in its own realm. Its return makes
        // the realm of this code current again.
        let switches_realm = target.realm != runtime.realm;
        if switches_realm {
            self.move_cell(temp, target.realm);
            self.masm.store64(&vm_field(offsets.vm_current_realm), temp);
        }

        // Call the native function: it returns a ThrowCompletionOr<Value>,
        // the value or exception in the first return register and whether it
        // is an exception in the low byte of the second.
        let returned = self.masm.new_label();
        if let Some(member) = target.host_member
            && self.runtime.raw_native_result == RawNativeResult::Registers
            && !matches!(this_operand, CallOperand::Empty)
        {
            // A member of a host interface with an entry: check the `this` value as the member says, and call the
            // entry with the wrapper, in the frame of the native function, whose realm is the current one. The
            // native function checks other `this` values itself, through the slow path of its adapter.
            // NB: The second argument register may hold the native frame, which the native function needs.
            let [vm_argument, wrapper_argument, wrapper, temp] =
                [registers[0], registers[1], registers[2], registers[3]];
            let native = self.masm.new_label();
            self.masm.load64(wrapper, &field(offsets.execution_context_this_value));
            self.unbox_object_or_branch(wrapper, wrapper, native);
            self.check_host_receiver(wrapper, member.receiver(), temp, native);
            self.masm.move64(wrapper_argument, wrapper);
            self.masm.move_imm64(scratch, member.entry().address() as u64);
            self.masm.move64(vm_argument, vm);
            self.masm.call_register(scratch);
            self.masm.jump(returned);
            self.masm.bind(native);
        }
        self.masm.move_imm64(scratch, entry.get());
        self.emit_raw_native_call(scratch);
        self.masm.bind(returned);
        let [value_register, variant] = [M::RETURN_GPRS[0], M::RETURN_GPRS[1]];
        let threw = self.masm.new_label();
        self.masm.branch_test32(Condition::NonZero, variant, 0xFF, threw);
        // Pop the frame, which is the running one, like the interpreter does.
        // NB: The temps may include the return registers.
        self.masm
            .load64(scratch, &vm_field(offsets.vm_running_execution_context));
        if let Some(site) = site {
            self.masm.sub64_imm(scratch, scratch, i64::from(site.frame_bytes));
        }
        self.masm.store64(&vm_field(offsets.vm_interpreter_stack_top), scratch);
        self.masm
            .store64(&vm_field(offsets.vm_running_execution_context), frame);
        if switches_realm {
            self.move_cell(scratch, runtime.realm);
            self.masm.store64(&vm_field(offsets.vm_current_realm), scratch);
        }
        if let (None, Some(dst)) = (site, dst) {
            let destination = self.slot_address(dst.raw())?;
            self.masm.store64(&destination, value_register);
        }
        self.masm.jump(done);

        // The runtime unwinds the frame of a native function that threw, at
        // an inlined call site once it materialized the frames of the
        // inlined calls below it.
        self.masm.bind(threw);
        if let Some(site) = site {
            self.masm.move64(registers[4], value_register);
            self.emit_inlined_site_runtime_call(runtime.inlined_raw_native_exception, site.index);
        } else {
            self.masm.move64(registers[1], value_register);
            self.masm.move64(registers[0], self.pinned.vm);
            self.masm.call_absolute(runtime.raw_native_exception);
        }
        self.masm.jump(check);
        Ok(())
    }

    /// Calls the raw native function at the address in the callee-saved register `target` with the VM, and leaves its
    /// `ThrowCompletionOr<Value>` in the return registers, however the function gives it (see `RawNativeResult`).
    pub(super) fn emit_raw_native_call(&mut self, target: Gpr) {
        let vm = self.pinned.vm;
        match self.runtime.raw_native_result {
            RawNativeResult::Registers => {
                self.masm.move64(M::ARGUMENT_GPRS[0], vm);
                self.masm.call_register(target);
            }
            RawNativeResult::Memory => self.masm.call_with_result_pointer(target, vm),
        }
    }

    /// Stores the header fields of a new frame at `new_frame` (allocated on
    /// the interpreter stack) that come from the function object and the VM,
    /// linked to the running frame like the interpreter's inline calls do,
    /// and adds the constant ones to `constants`, for `emit_constant_fields()`. Its `this`
    /// value and slots are left to the caller. Clobbers `function_register`
    /// and `temp`. The fields come from snapshot executable `executable`,
    /// the entry of the frame's own function: closures that share one
    /// executable each have an entry, with their own environments.
    fn emit_frame_header(
        &mut self,
        executable: u32,
        new_frame: Gpr,
        function_register: Gpr,
        temp: Gpr,
        header: &FrameHeader,
        constants: &mut ZoneVec<'_, ConstantField>,
    ) {
        let offsets = self.runtime.offsets;
        let snapshot = &self.snapshot.executables[executable as usize];
        let function_fields = snapshot.function_fields;
        let builtin = snapshot.builtin;
        if builtin {
            // NB: Frames of builtins written in JavaScript have the
            //     environments of their caller, the running frame, and no
            //     script or module.
            let caller_field = |offset: u32| Address::new(self.pinned.frame, offset as i32);
            let field = |offset: u32| StoreAddress::outside_heap(Address::new(new_frame, offset as i32));
            self.masm
                .load64(temp, &caller_field(offsets.execution_context_lexical_environment));
            self.masm
                .store64(&field(offsets.execution_context_lexical_environment), temp);
            self.masm
                .store64(&field(offsets.execution_context_caller_frame), self.pinned.frame);
            constants.extend([
                (
                    offsets.execution_context_function,
                    8,
                    Field::Cell(header.function.function),
                ),
                // NB: Frames get their id when the debugger first needs it.
                (offsets.execution_context_frame_id, 8, Field::Bits(0)),
            ]);
        } else if let Some(fields) = function_fields {
            // NB: The words of the function its frames start with stay the same for its lifetime.
            self.masm.store64(
                &StoreAddress::outside_heap(Address::new(new_frame, offsets.execution_context_caller_frame as i32)),
                self.pinned.frame,
            );
            constants.extend([
                (
                    offsets.execution_context_function,
                    8,
                    Field::Cell(header.function.function),
                ),
                (
                    offsets.execution_context_lexical_environment,
                    8,
                    Field::Cell(fields.environment),
                ),
                // NB: Frames get their id when the debugger first needs it.
                (offsets.execution_context_frame_id, 8, Field::Bits(0)),
            ]);
        } else {
            self.move_cell(function_register, header.function.function);
            self.emit_function_fields(new_frame, function_register, temp);
        }
        self.frame_header_field_constants(header, constants);
    }

    /// Adds to `constants` the constant fields of a new frame that do not
    /// depend on its function object, apart from its realm.
    fn frame_header_field_constants(&self, header: &FrameHeader, constants: &mut ZoneVec<'_, ConstantField>) {
        let offsets = self.runtime.offsets;
        self.frame_header_constants(
            &FrameHeaderConstants {
                passed_argument_count: header.passed_argument_count,
                return_pc: header.return_pc,
                dst: header.dst,
                returns_to_native_caller: header.returns_to_native_caller,
            },
            constants,
        );
        constants.extend([
            (offsets.execution_context_executable, 8, Field::Cell(header.executable)),
            (
                offsets.execution_context_slot_count,
                4,
                Field::Bits(u64::from(header.slot_count)),
            ),
            (
                offsets.execution_context_argument_count,
                4,
                Field::Bits(u64::from(header.argument_count)),
            ),
        ]);
    }

    /// Stores the fields of a new frame that come from its function (whose
    /// address `function_register` holds), its frame id and its caller, the
    /// running frame. Clobbers `temp`.
    pub(super) fn emit_function_fields(&mut self, new_frame: Gpr, function_register: Gpr, temp: Gpr) {
        let offsets = self.runtime.offsets;
        let field = |offset: u32| StoreAddress::outside_heap(Address::new(new_frame, offset as i32));
        self.masm
            .store64(&field(offsets.execution_context_function), function_register);
        let function_field = |offset: u32| Address::new(function_register, offset as i32);
        // NB: ECMAScript functions always have an environment.
        self.emit_load_compressed_cell(temp, &function_field(offsets.ecmascript_function_environment));
        self.masm
            .store64(&field(offsets.execution_context_lexical_environment), temp);
        // NB: Frames get their id when the debugger first needs it.
        self.masm.store_imm64(&field(offsets.execution_context_frame_id), 0);
        self.masm
            .store64(&field(offsets.execution_context_caller_frame), self.pinned.frame);
    }

    /// The fields every new frame starts with: no code ran in it yet, it is
    /// not initialized, and whether its caller waits for it in native code
    /// (and so runs it in JIT code until the runtime finishes it, see
    /// `finish_direct_call`).
    pub(super) fn new_frame_constants(&self, returns_to_native_caller: bool) -> [ConstantField; 9] {
        let offsets = self.runtime.offsets;
        [
            (offsets.execution_context_program_counter, 4, Field::Bits(0)),
            (offsets.execution_context_caller_is_construct, 1, Field::Bits(0)),
            (offsets.execution_context_caller_is_derived_construct, 1, Field::Bits(0)),
            (offsets.execution_context_returns_promise_to_caller, 1, Field::Bits(0)),
            (offsets.execution_context_frame_initialized, 1, Field::Bits(0)),
            // OPTIMIZATION: Clear suspend_kind and is_resumed_async_function together so a single
            //               store can clear their whole word.
            (offsets.execution_context_suspend_kind, 2, Field::Bits(0)),
            (offsets.execution_context_new_target, 8, Field::Value(value::UNDEFINED)),
            (
                offsets.execution_context_returns_to_native_caller,
                1,
                Field::Bits(u64::from(returns_to_native_caller)),
            ),
            (
                offsets.execution_context_runs_jit_code,
                1,
                Field::Bits(u64::from(returns_to_native_caller)),
            ),
        ]
    }

    /// Adds to `constants` the constant fields of a new frame that do not depend on its function.
    fn frame_header_constants(&self, header: &FrameHeaderConstants, constants: &mut ZoneVec<'_, ConstantField>) {
        let offsets = self.runtime.offsets;
        constants.extend(self.new_frame_constants(header.returns_to_native_caller));
        constants.extend([
            (
                offsets.execution_context_passed_argument_count,
                4,
                Field::Bits(u64::from(header.passed_argument_count)),
            ),
            (
                offsets.execution_context_caller_return_pc,
                4,
                Field::Bits(u64::from(header.return_pc)),
            ),
            (
                offsets.execution_context_caller_dst_raw,
                4,
                Field::Bits(u64::from(header.dst)),
            ),
        ]);
    }

    /// The size of `frame` and how many argument slots it has.
    fn inline_frame_size(&self, frame: &InlineFrame<'_>) -> Result<(i32, u32), CompileFailure> {
        let snapshot = &self.snapshot.executables[frame.executable as usize];
        let function = snapshot.function.ok_or(CompileFailure::InvalidBytecode {
            pc: frame.call_pc,
            reason: "inlined executable without a function",
        })?;
        let argument_count = frame.passed_argument_count.max(function.formal_parameter_count);
        let slot_count = snapshot.layout.arguments_base() + argument_count;
        let slots = u64::from(self.runtime.offsets.execution_context_slots);
        Ok((super::checked_i32(slots + 8 * u64::from(slot_count))?, argument_count))
    }

    /// Materializes the frame of an inlined call from the running frame, like the interpreter's inline calls do,
    /// uninitialized (with its reserved registers and arguments). JIT code checked at entry that the interpreter stack
    /// has room for it. Frame slots address the new frame afterwards, but the VM only knows of it after
    /// `emit_run_pushed_inline_frames()`, which the caller calls once it pushed the last frame.
    ///
    /// The frame is right after the running one if that is a frame of an inlined call pushed before, and at the top of
    /// the interpreter stack otherwise. Returns the size of the new frame. Clobbers `inline_frame_temps()` and a lowering
    /// floating point register.
    ///
    /// The slow paths in an inlined callee push the same frame, so the code that does is out of line, once for each.
    pub(super) fn emit_push_inline_frame(&mut self, frame: InlineFrame<'a>) -> Result<i32, CompileFailure> {
        let (frame_size, _) = self.inline_frame_size(&frame)?;
        let known = self.inline_frame_stubs.iter().rev().find(|(known, _)| *known == frame);
        let label = known.map(|(_, label)| *label).unwrap_or_else(|| {
            let label = self.masm.new_label();
            self.inline_frame_stubs.push((frame, label));
            label
        });
        self.masm.call(label);
        Ok(frame_size)
    }

    /// The registers that pushing the frame of an inlined call clobbers.
    pub(super) fn inline_frame_temps() -> [Gpr; 3] {
        let mut registers = super::slow_path_calls::slow_path_saved_registers::<M>().iter();
        core::array::from_fn(|_| registers.next().expect("there are enough caller-saved registers"))
    }

    /// The code of `emit_push_inline_frame()`. It runs with the return address where a call leaves it, so it does not
    /// use the locals or call anything.
    pub(super) fn emit_inline_frame_stubs(&mut self) -> Result<(), CompileFailure> {
        let stubs = self.inline_frame_stubs.take();
        if !stubs.is_empty() {
            self.annotate(super::CodeAnnotation::Tail("frames of inlined calls"));
        }
        for (frame, label) in stubs {
            self.masm.bind(label);
            self.emit_inline_frame(&frame)?;
            self.masm.ret();
        }
        Ok(())
    }

    fn emit_inline_frame(&mut self, frame: &InlineFrame<'_>) -> Result<(), CompileFailure> {
        let &InlineFrame {
            executable,
            call_pc,
            return_pc,
            dst,
            passed_argument_count,
            construct_new_target,
            this,
            closure,
            initial_arguments,
            previous_frame_size,
        } = frame;
        let (_, argument_count) = self.inline_frame_size(frame)?;
        let snapshot = &self.snapshot.executables[executable as usize];
        let function = snapshot.function.expect("the frame has a size");
        let layout = snapshot.layout;
        let offsets = self.runtime.offsets;
        let arguments_base = layout.arguments_base();
        let slot_count = arguments_base + argument_count;
        let [new_frame, temp, function_register] = Self::inline_frame_temps();

        // The caller is at its call, which is where stack traces show it.
        let program_counter = self.frame_field(offsets.execution_context_program_counter);
        self.masm.store_imm32(&program_counter, call_pc);
        match previous_frame_size {
            Some(size) => self.masm.add64_imm(new_frame, self.pinned.frame, i64::from(size)),
            None => self.masm.load64(
                new_frame,
                &Address::new(self.pinned.vm, offsets.vm_interpreter_stack_top as i32),
            ),
        }

        let header = FrameHeader {
            function,
            executable: snapshot.cell,
            passed_argument_count,
            argument_count,
            slot_count,
            return_pc,
            dst,
            returns_to_native_caller: false,
        };
        let mut constants = self.spare_fields.take();
        constants.clear();
        match closure {
            Some(closure) => {
                self.emit_function_fields(new_frame, closure, temp);
                self.frame_header_field_constants(&header, &mut constants);
            }
            None => self.emit_frame_header(executable, new_frame, function_register, temp, &header, &mut constants),
        }
        if let Some(new_target) = construct_new_target {
            let new_target = self.boxed_object(new_target);
            for field in &mut *constants {
                if field.0 == offsets.execution_context_caller_is_construct {
                    field.2 = Field::Bits(1);
                } else if field.0 == offsets.execution_context_new_target {
                    field.2 = Field::Value(new_target);
                }
            }
        }
        let slot = |index: u32| offsets.execution_context_slots + 8 * index;
        let this_fields = [offsets.execution_context_this_value, slot(THIS_VALUE_REGISTER)];
        match this {
            Some(this) => {
                for field in this_fields {
                    self.masm.store64(
                        &StoreAddress::outside_heap(Address::new(new_frame, super::checked_i32(u64::from(field))?)),
                        this,
                    );
                }
            }
            None => constants.extend(this_fields.map(|field| (field, 8, Field::Value(value::EMPTY)))),
        }
        // NB: The garbage collector visits only the reserved registers and
        //     the arguments of frames that are not initialized.
        let reserved_registers = layout.registers_and_locals_count.min(RESERVED_REGISTER_COUNT);
        for register in (0..reserved_registers).filter(|register| *register != THIS_VALUE_REGISTER) {
            constants.push((slot(register), 8, Field::Value(value::EMPTY)));
        }
        let mut arguments = ZoneVec::new_in(self.work);
        arguments.extend((arguments_base..slot_count).map(|argument| (argument, Some(value::UNDEFINED))));
        for &(argument, value) in initial_arguments {
            if let Some((_, initial)) = arguments.get_mut((argument - arguments_base) as usize) {
                *initial = value;
            }
        }
        constants.extend(
            arguments
                .iter()
                .filter_map(|&(argument, value)| Some((slot(argument), 8, Field::Value(value?)))),
        );
        self.emit_constant_fields_with_vector(
            NewMemory::Frame(new_frame),
            temp,
            &mut constants,
            Self::lowering_fpr(0),
            &[],
        )?;
        self.spare_fields = constants;
        // Frame slots now address the new frame.
        self.masm.move64(self.pinned.frame, new_frame);
        Ok(())
    }

    /// Makes the last frame that `emit_push_inline_frame()` pushed, of `frame_size` bytes, the running frame of the VM.
    /// Clobbers `temp`.
    pub(super) fn emit_run_pushed_inline_frames(&mut self, frame_size: i32, temp: Gpr) {
        let offsets = self.runtime.offsets;
        let (vm, frame) = (self.pinned.vm, self.pinned.frame);
        self.masm.add64_imm(temp, frame, i64::from(frame_size));
        self.masm.store64(
            &StoreAddress::outside_heap(Address::new(vm, offsets.vm_interpreter_stack_top as i32)),
            temp,
        );
        self.masm.store64(
            &StoreAddress::outside_heap(Address::new(vm, offsets.vm_running_execution_context as i32)),
            frame,
        );
    }

    /// Pops the `count` innermost frames, the frames of inlined calls that
    /// compiled code or the runtime pushed for a slow path, like the runtime
    /// unwinds inline frames, and makes the caller of the outermost one the
    /// running frame again.
    pub(super) fn emit_pop_inline_frames(&mut self, count: usize) {
        let offsets = self.runtime.offsets;
        let (vm, frame, scratch) = (self.pinned.vm, self.pinned.frame, self.pinned.scratch);
        let caller_frame = Address::new(frame, offsets.execution_context_caller_frame as i32);
        let Some(inner_frames) = count.checked_sub(1) else {
            return;
        };
        for _ in 0..inner_frames {
            self.masm.load64(frame, &caller_frame);
        }
        self.masm.load64(scratch, &caller_frame);
        self.masm.store64(
            &StoreAddress::outside_heap(Address::new(vm, offsets.vm_interpreter_stack_top as i32)),
            frame,
        );
        self.masm.store64(
            &StoreAddress::outside_heap(Address::new(vm, offsets.vm_running_execution_context as i32)),
            scratch,
        );
        self.masm.move64(frame, scratch);
    }

    /// Stores the constant `fields` of `memory`, merging adjacent ones
    /// into wide stores. Clobbers `temp` and the first lowering FPR.
    pub(super) fn emit_constant_fields(
        &mut self,
        memory: NewMemory,
        temp: Gpr,
        fields: &mut [ConstantField],
    ) -> Result<(), CompileFailure> {
        self.emit_constant_fields_with_vector(memory, temp, fields, Self::lowering_fpr(0), &[])
    }

    /// Like `emit_constant_fields()`, with an explicit vector register.
    /// The 8-byte fields at the offsets `overwritten`, which
    /// the caller stores afterwards, may get any value. Clobbers `temp` and
    /// `vector`.
    pub(super) fn emit_constant_fields_with_vector(
        &mut self,
        memory: NewMemory,
        temp: Gpr,
        fields: &mut [ConstantField],
        vector: Fpr,
        overwritten: &[u32],
    ) -> Result<(), CompileFailure> {
        fields.sort_unstable_by_key(|(offset, _, _)| *offset);
        let cell_fields = take_cell_fields(self.work, self.cell_encoding, fields)?;
        // The cell's own store below writes the whole field, so the zero it leaves in `fields` needn't be stored.
        // The cells come in offset order, since `fields` is sorted.
        let stored_as_cell = |offset: u32, size: usize| {
            cell_fields
                .binary_search_by_key(&offset, |&(cell_offset, _)| cell_offset)
                .is_ok_and(|index| match cell_fields[index].1 {
                    CellField::Word(_) => size == 8,
                    CellField::Compressed(_) => size == 4,
                })
        };
        // The values `temp` and `vector` hold, to store repeated values
        // without materializing them again.
        let mut held = None;
        let mut held_vector = None;
        let mut next_field = 0;
        let mut bytes = self.spare_bytes.take();
        while next_field < fields.len() {
            let start = fields[next_field].0;
            bytes.clear();
            while let Some(&(offset, size, field)) = fields.get(next_field) {
                if start + bytes.len() as u32 != offset {
                    break;
                }
                let Field::Bits(bits) = field else {
                    unreachable!("take_cell_fields() left only plain bits");
                };
                bytes.extend_from_slice(&bits.to_le_bytes()[..size as usize]);
                next_field += 1;
            }
            let mut index = 0;
            while index < bytes.len() {
                let offset = start + index as u32;
                let address = memory.at(super::checked_i32(u64::from(offset))?);
                let remaining = bytes.len() - index;
                let word_cost = |word_offset: u32, word: u64, held: Option<u64>| {
                    if overwritten.contains(&word_offset) || stored_as_cell(word_offset, 8) {
                        0
                    } else if i32::try_from(word as i64).is_ok() || held == Some(word) {
                        1
                    } else {
                        2
                    }
                };
                // NB: A 16-byte store takes one instruction and a load from the
                //     constant pool, which pays off when its words do not all
                //     fit store immediates.
                if remaining >= 16 && offset.is_multiple_of(8) {
                    let chunk = u128::from_le_bytes(bytes[index..index + 16].try_into().expect("16 bytes"));
                    // NB: A load pays off sooner if the same 16 bytes follow. Looking at one repeat is enough to tell.
                    let repeats = bytes[index..]
                        .as_chunks::<16>()
                        .0
                        .iter()
                        .take(2)
                        .take_while(|next| **next == chunk.to_le_bytes())
                        .count();
                    let vector_cost = repeats + usize::from(held_vector != Some(chunk));
                    let words = [chunk as u64, (chunk >> 64) as u64];
                    let scalar_cost = (0..2 * repeats)
                        .map(|word| word_cost(offset + 8 * word as u32, words[word % 2], held))
                        .sum::<usize>();
                    if vector_cost < scalar_cost {
                        if held_vector != Some(chunk) {
                            self.masm.load_imm128(vector, chunk);
                            held_vector = Some(chunk);
                        }
                        self.masm.store128(&address, vector);
                        index += 16;
                        continue;
                    }
                }
                let size = [8, 4, 2, 1]
                    .into_iter()
                    .find(|size| remaining >= *size && offset.is_multiple_of(*size as u32))
                    .unwrap_or(1);
                let mut word = [0u8; 8];
                word[..size].copy_from_slice(&bytes[index..index + size]);
                let bits = u64::from_le_bytes(word);
                match size {
                    8 if overwritten.contains(&offset) || stored_as_cell(offset, 8) => {}
                    8 if i32::try_from(bits as i64).is_ok() => self.masm.store_imm64(&address, bits),
                    // NB: The low half of the held vector stores as a double.
                    8 if held != Some(bits) && held_vector.is_some_and(|held_vector| held_vector as u64 == bits) => {
                        self.masm.store_double(&address, vector);
                    }
                    8 => {
                        if held != Some(bits) {
                            self.masm.move_imm64(temp, bits);
                            held = Some(bits);
                        }
                        self.masm.store64(&address, temp);
                    }
                    4 if stored_as_cell(offset, 4) => {}
                    4 => self.masm.store_imm32(&address, bits as u32),
                    2 => self.masm.store_imm16(&address, bits as u16),
                    _ => self.masm.store_imm8(&address, bits as u8),
                }
                index += size;
            }
        }
        self.spare_bytes = bytes;
        for (offset, field) in cell_fields {
            if overwritten
                .iter()
                .any(|&word_offset| (word_offset..word_offset + 8).contains(&offset))
            {
                continue;
            }
            let address = memory.at(super::checked_i32(u64::from(offset))?);
            match field {
                CellField::Word(cell) => self.masm.store_cell64(&address, cell),
                CellField::Compressed(compressed) => self.masm.store_cell32(&address, compressed),
            }
        }
        Ok(())
    }
}

/// Takes the cells out of `fields`, which then hold zeros in their place, as the stores that put them back, so that
/// the code holds each cell where a relocation finds it (see `crate::relocation`). Only what a field holds says if it
/// is a cell, never its bits.
fn take_cell_fields<'w>(
    work: &'w Zone,
    encoding: CellEncoding,
    fields: &mut [ConstantField],
) -> Result<ZoneVec<'w, (u32, CellField)>, CompileFailure> {
    let mut cell_fields = ZoneVec::new_in(work);
    for (offset, size, field) in fields.iter_mut() {
        let cell = match (*field, *size) {
            (Field::Bits(_), _) => continue,
            (Field::Value(value), 8) if encoding.is_cell_value(value) => CellField::Word(CellConstant::value(value)),
            (Field::Value(value), 8) => {
                *field = Field::Bits(value);
                continue;
            }
            (Field::Cell(cell), 8) if cell.is_null() => {
                *field = Field::Bits(0);
                continue;
            }
            (Field::Cell(cell), 8) => CellField::Word(CellConstant::address(cell)),
            (Field::CompressedCell(compressed), 4) if compressed.is_null() => {
                *field = Field::Bits(0);
                continue;
            }
            (Field::CompressedCell(compressed), 4) => CellField::Compressed(compressed),
            _ => return Err(CompileFailure::CodeGeneration),
        };
        cell_fields.push((*offset, cell));
        *field = Field::Bits(0);
    }
    Ok(cell_fields)
}

/// What `emit_constant_fields()` initializes: an execution context or a new cell, neither of which takes write barriers.
#[derive(Clone, Copy)]
pub(super) enum NewMemory {
    Frame(Gpr),
    Cell(NewCell),
}

impl NewMemory {
    fn at(self, offset: i32) -> StoreAddress {
        match self {
            NewMemory::Frame(frame) => StoreAddress::outside_heap(Address::new(frame, offset)),
            NewMemory::Cell(cell) => cell.at(offset),
        }
    }
}

/// A field of `emit_constant_fields()` that holds a cell the code embeds.
#[derive(Clone, Copy)]
enum CellField {
    Word(CellConstant),
    Compressed(CompressedCell),
}

/// The slot count and size in bytes of the frame a direct call of `target`
/// with `argument_count` arguments pushes, if it fits.
fn direct_call_frame_size(
    target: &DirectCallTarget,
    argument_count: u32,
    offsets: &RuntimeOffsets,
) -> Option<(u32, i32)> {
    let formal_count = argument_count.max(target.function.formal_parameter_count);
    let slot_count = target
        .registers_and_locals_and_constants_count
        .checked_add(formal_count)?;
    let frame_size = i32::try_from(u64::from(offsets.execution_context_slots) + 8 * u64::from(slot_count)).ok()?;
    Some((slot_count, frame_size))
}
