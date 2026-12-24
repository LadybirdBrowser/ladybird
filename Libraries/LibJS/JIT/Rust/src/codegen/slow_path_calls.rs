/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Calls of slow paths on values (`Op::CallSlowPath`), the publication of
//! the frames of inlined calls they and calls run in, and the out of line
//! code of nodes.

use super::Codegen;
use super::Register;
use super::RegisterList;
use super::lowering_info::lowering_info;
use super::register_of;
use crate::CompileFailure;
use crate::asm::Address;
use crate::asm::Architecture;
use crate::asm::Condition;
use crate::asm::FprSet;
use crate::asm::Gpr;
use crate::asm::GprSet;
use crate::asm::Label;
use crate::asm::PortableMacroAssembler;
use crate::asm::StoreAddress;
use crate::bytecode::OpCode;
use crate::code::Repr;
use crate::code::SiteKind;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::value;
use crate::regalloc::Location;
use crate::regalloc::NodeAllocation;
use crate::snapshot::arith_feedback;

/// The slow path call of one instruction, of a `CallSlowPath` node.
#[derive(Debug, Clone, Copy)]
pub(super) struct SlowPath {
    pub(super) node: NodeId,
    pub(super) opcode: OpCode,
    pub(super) executable: u32,
}

/// The frames of inlined calls published for a slow path or call.
#[derive(Debug, Default)]
pub(super) struct PublishedFrames {
    count: usize,
    /// Where compiled code that applied the operator of the slow path to two
    /// BigInts continues.
    big_int_operation_done: Option<Label>,
}

/// The registers a slow path call clobbers that may hold values.
pub(super) fn slow_path_saved_registers<M: PortableMacroAssembler>() -> GprSet {
    M::CALLER_SAVED_GPRS.intersection(M::ALLOCATABLE_GPRS)
}

/// Publishing inline frames and marshalling arguments can clobber inputs and values needed
/// only on an exit. Save those as well as the registers live across the call. The exit sites
/// use the same order to find their values in the saves area.
pub(super) fn slow_path_saved_registers_of<M: PortableMacroAssembler>(allocation: NodeAllocation) -> RegisterList<Gpr> {
    let mut needed = allocation.live_gprs;
    let exit_values = allocation.exit_values.iter().map(|(_, location)| location);
    for location in allocation.inputs.iter().chain(exit_values) {
        if let Location::Register(register) = *location
            && let Register::General(register) = register_of(register)
        {
            needed = needed.with(register);
        }
    }
    needed.intersection(slow_path_saved_registers::<M>()).iter().collect()
}

/// The floating point registers to save with `slow_path_saved_registers_of()`, for the same reasons.
pub(super) fn slow_path_saved_floats_of<M: PortableMacroAssembler>(allocation: NodeAllocation) -> FprSet {
    let mut needed = allocation.live_fprs;
    let exit_values = allocation.exit_values.iter().map(|(_, location)| location);
    for location in allocation.inputs.iter().chain(exit_values) {
        if let Location::Register(register) = *location
            && let Register::Float(register) = register_of(register)
        {
            needed = needed.with(register);
        }
    }
    needed.intersection(M::CALLER_SAVED_FPRS)
}

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// Registers to preserve around a helper that returns the node's result. The helper takes
    /// its arguments before the call and does not need to recover inputs or publish frames.
    pub(super) fn registers_live_across_call(&self, node: NodeId) -> RegisterList<Gpr> {
        slow_path_saved_registers::<M>()
            .intersection(self.allocation.node(node).live_gprs)
            .iter()
            .collect()
    }

    /// The floating point registers the code of `node`, which declares `Clobbers::Unsaved`, saves around its runtime
    /// calls.
    pub(super) fn saved_floats_of(&self, node: NodeId) -> FprSet {
        slow_path_saved_floats_of::<M>(self.allocation.node(node))
    }

    /// The address of the word of the saves area for float `index` of `saved_floats_of()`, after the words of the
    /// general purpose registers.
    pub(super) fn float_save_address(&self, index: usize) -> StoreAddress {
        self.save_address(Self::float_saves_start() + index)
    }

    /// The word of the saves area where those of the floating point registers start.
    pub(super) fn float_saves_start() -> usize {
        slow_path_saved_registers::<M>().len()
    }

    /// Stores the floating point registers of `saved_floats_of()` into the saves area, in order.
    pub(super) fn emit_save_floats(&mut self, node: NodeId) {
        for (index, register) in self.saved_floats_of(node).iter().enumerate() {
            let address = self.float_save_address(index);
            self.masm.store_double(&address, register);
        }
    }

    /// Loads the floating point registers `emit_save_floats()` stored: every one, or only the `live` ones.
    pub(super) fn emit_restore_floats(&mut self, node: NodeId, live: Option<FprSet>) {
        for (index, register) in self.saved_floats_of(node).iter().enumerate() {
            if live.is_none_or(|live| live.contains(register)) {
                let address = self.float_save_address(index);
                self.masm.load_double(register, &address);
            }
        }
    }

    /// Before a runtime call in the code of `node`: stores `registers` into the saves area, in order, and after
    /// them the floating point registers that hold values living across the node.
    pub(super) fn emit_save_across_call(&mut self, node: NodeId, registers: &[Gpr]) {
        self.emit_save_registers(registers);
        self.emit_save_floats(node);
    }

    /// Loads what `emit_save_across_call()` stored.
    pub(super) fn emit_restore_after_call(&mut self, node: NodeId, registers: &[Gpr]) {
        self.emit_restore_registers(registers, None);
        self.emit_restore_floats(node, None);
    }

    /// The out of line code of nodes, after the last block.
    pub(super) fn emit_deferred_code(&mut self) -> Result<(), CompileFailure> {
        self.emit_deferred_vm_cache_probes()?;
        self.emit_deferred_cache_probes()?;
        self.emit_deferred_direct_calls()?;
        self.emit_deferred_allocations();
        self.emit_deferred_storage_growths();
        self.emit_deferred_equality_calls();
        Ok(())
    }

    /// Publishes the frames of the inlined calls a slow path call `node` is
    /// in, for its slow path to run in the innermost one: the runtime pushes
    /// them with their headers (see `SiteKind::Publish`). Clobbers every
    /// register a call clobbers. Returns what `emit_pop_published_frames()`
    /// undoes if the slow path continues in compiled code. The slow path of
    /// an operator on two BigInts needs no frames: compiled code applies it
    /// here and continues after that.
    pub(super) fn emit_publish_frames(
        &mut self,
        node: NodeId,
        saved: &[Gpr],
    ) -> Result<(PublishedFrames, super::InputRegisters), CompileFailure> {
        if !self.publishes_frames(node) {
            return Ok((
                PublishedFrames::default(),
                super::InputRegisters::Saved(saved.iter().copied().collect()),
            ));
        }
        let frame_state = self
            .graph
            .node(node)
            .frame_state
            .expect("publishing nodes have a frame state");
        let big_int_operation_done = self.emit_big_int_operation(node, saved)?;
        let pushed = self.graph.frame_state_chain(frame_state).count() - 1;
        let published = PublishedFrames {
            count: pushed,
            big_int_operation_done,
        };
        // NB: Compiled code writes the headers itself, unless a value they
        //     need is one it cannot write (a virtual object).
        let compiled_code_writes_headers = slow_path_saved_registers::<M>().len() >= 5
            && self.graph.frame_state_chain(frame_state).take(pushed).all(|id| {
                let frame_state = self.graph.frame_state(id);
                let arguments_base = self.snapshot.executables[frame_state.executable as usize]
                    .layout
                    .arguments_base();
                frame_state.values.iter().all(|(slot, value)| {
                    let is_header = *slot == crate::bytecode::THIS_VALUE_REGISTER
                        || *slot == crate::ir::CALLEE_SLOT
                        || (*slot >= arguments_base && *slot != crate::ir::VIRTUAL_OBJECT_PROPERTY);
                    !is_header
                        || !(matches!(self.graph.node(*value).op, Op::VirtualObject { .. })
                            || self.graph.node(*value).repr == Some(Repr::Pointer))
                })
            });
        if compiled_code_writes_headers {
            self.emit_published_frames(node, saved)?;
            return Ok((published, super::InputRegisters::Saved(saved.iter().copied().collect())));
        }
        let index = u32::try_from(self.sites.len()).expect("site count fits in u32");
        self.sites.push((node, SiteKind::Publish));
        let exit_index = self.local_address(self.locals.exit_index);
        self.masm.store_imm32(&exit_index, index);
        self.emit_exit_runtime_call();
        let frame = self.pinned.frame;
        self.masm.load64(
            frame,
            &Address::new(self.pinned.vm, self.runtime.offsets.vm_running_execution_context as i32),
        );
        Ok((published, super::InputRegisters::Dumped))
    }

    /// Pops the frames `emit_publish_frames()` published, once the slow path
    /// or call continues in compiled code with its result in its output.
    pub(super) fn emit_pop_published_frames(&mut self, published: PublishedFrames) {
        for _ in 0..published.count {
            self.emit_pop_inline_frame();
        }
        if let Some(done) = published.big_int_operation_done {
            self.masm.bind(done);
        }
    }

    /// If `node` is the slow path call of an operator that saw BigInts: calls
    /// the runtime's operator on two BigInts, and if it applies to the
    /// operands, branches to the returned label with the result in the node's
    /// output register. Otherwise continues with the `saved` registers, stored
    /// in the saves area, as they were.
    fn emit_big_int_operation(&mut self, node: NodeId, saved: &[Gpr]) -> Result<Option<Label>, CompileFailure> {
        let graph = self.graph;
        let Op::CallSlowPath {
            opcode, executable, pc, ..
        } = graph.node(node).op
        else {
            return Ok(None);
        };
        let address = (self.runtime.big_int_operations.0)(opcode);
        if address == 0 {
            return Ok(None);
        }
        let instruction = self.decoded(executable, pc)?.instruction;
        let feedback = self.snapshot.executables[executable as usize].feedback.arith;
        let saw_big_ints = instruction
            .feedback_slots()
            .arith
            .and_then(|slot| self.snapshot[feedback].get(usize::from(slot)))
            .is_some_and(|feedback| feedback & arith_feedback::BIG_INT != 0);
        // NB: Unboxed inputs are no BigInts.
        let is_boxed = |input: &NodeId| graph.node(*input).repr == Some(Repr::Tagged);
        if !saw_big_ints || !graph.node(node).inputs.iter().all(is_boxed) {
            return Ok(None);
        }

        let registers = super::InputRegisters::Saved(saved.iter().copied().collect());
        self.load_input(M::ARGUMENT_GPRS[1], node, 0, &registers);
        self.load_input(M::ARGUMENT_GPRS[2], node, 1, &registers);
        self.masm.move64(M::ARGUMENT_GPRS[0], self.pinned.vm);
        self.masm.call_absolute(address);

        let result = M::RETURN_GPRS[0];
        let declined = self.masm.new_label();
        let done = self.masm.new_label();
        self.masm
            .branch64_imm(Condition::Equal, result, value::EMPTY as i64, declined);
        if let Some(Location::Register(output)) = self.allocation.output(node) {
            let output = Gpr(output);
            // NB: The value of a conditional jump is the pc it jumps to.
            if let Some((_, _, true_target, false_target)) = instruction.jump_operands() {
                let is_false = self.masm.new_label();
                self.masm
                    .branch64_imm(Condition::NotEqual, result, value::TRUE as i64, is_false);
                self.masm.move_imm32(output, true_target);
                self.masm.jump(done);
                self.masm.bind(is_false);
                self.masm.move_imm32(output, false_target);
            } else {
                self.masm.move64(output, result);
            }
        }
        self.masm.jump(done);
        self.masm.bind(declined);
        // NB: Publishing the frames reads the values of their headers where the allocation has them.
        self.emit_restore_registers(saved, None);
        self.emit_restore_floats(node, None);
        Ok(Some(done))
    }

    /// Whether `node` runs in the published frames of the inlined calls it is
    /// in (see `emit_publish_frames()`): a slow path call or a call in an
    /// inlined callee that does not run without those frames.
    pub(super) fn publishes_frames(&self, node: NodeId) -> bool {
        let node = self.graph.node(node);
        let in_inlined_callee = node
            .frame_state
            .is_some_and(|frame_state| self.graph.frame_state(frame_state).parent.is_some());
        in_inlined_callee && lowering_info(node).publishes_frames
    }

    /// The address of word `index` of the saves area.
    pub(super) fn save_address(&self, index: usize) -> StoreAddress {
        self.note_saves_area_use();
        let offset = self.locals.saves + 8 * index as u32;
        // The storage growth subroutine uses these slots too. Its return address changes
        // the stack pointer on x86-64, but leaves the frame pointer in place.
        match M::ARCHITECTURE {
            Architecture::X86_64 => {
                StoreAddress::outside_heap(Address::new(M::FRAME_POINTER, self.local_frame_pointer_offset(offset)))
            }
            Architecture::AArch64 => self.local_address(offset),
        }
    }

    /// Stores `registers` into the saves area, in order.
    pub(super) fn emit_save_registers(&mut self, registers: &[Gpr]) {
        for (index, register) in registers.iter().enumerate() {
            let address = self.save_address(index);
            self.masm.store64(&address, *register);
        }
    }

    /// Loads the registers still live after the call from their original positions in the saves area.
    pub(super) fn emit_restore_registers(&mut self, registers: &[Gpr], live: Option<GprSet>) {
        for (index, register) in registers.iter().enumerate() {
            if live.is_none_or(|live| live.contains(*register)) {
                let address = self.save_address(index);
                self.masm.load64(*register, &address);
            }
        }
    }

    /// Whether the code of `node` uses the saves area (see `LoweringInfo::uses_saves_area`), or publishes frames,
    /// which uses it too.
    pub(super) fn uses_saves_area(&self, node: NodeId) -> bool {
        lowering_info(self.graph.node(node)).uses_saves_area || self.publishes_frames(node)
    }

    /// A `SlowPathOutput` node: output `index` of the `CallSlowPath` node
    /// right before it, from the record of operands its slow path wrote.
    pub(super) fn emit_slow_path_output(&mut self, node: NodeId, index: u8) -> Result<(), CompileFailure> {
        let call = self.graph.node(node).inputs[0];
        let Op::CallSlowPath {
            opcode, executable, pc, ..
        } = self.graph.node(call).op
        else {
            unreachable!("slow path outputs are of slow path calls");
        };
        let layout = crate::bytecode::slow_path_layout(opcode);
        debug_assert_ne!(
            layout.abi,
            crate::bytecode::SlowPathAbi::Scalar,
            "slow paths with several outputs return them in the record"
        );
        let mut outputs = 0;
        let mut output_field = None;
        for (field_index, field) in layout.fields.iter().enumerate() {
            if field.role == crate::bytecode::OperandRole::In {
                continue;
            }
            if self.read_operand(executable, pc, field.instruction_offset)? != crate::bytecode::Operand::INVALID {
                if outputs == usize::from(index) {
                    output_field = Some(field_index as u32);
                }
                outputs += 1;
            }
        }
        let field_index = output_field.expect("the slow path has the output");
        let record = self.local_address(self.locals.record + 8 * field_index);
        self.masm.load64(self.output(node), &record);
        Ok(())
    }

    /// A `CallSlowPath` node: runs the slow path of its instruction with
    /// the node's inputs as operands, keeping live values in their registers,
    /// and puts the slow path's output into the node's output register.
    pub(super) fn emit_call_slow_path(&mut self, slow_path: SlowPath) -> Result<(), CompileFailure> {
        let node = slow_path.node;
        let inlined = slow_path.executable != 0;
        let output = match self.allocation.node(node).output {
            Some(Location::Register(register)) => Some(Gpr(register)),
            _ => None,
        };
        let saved = slow_path_saved_registers_of::<M>(self.allocation.node(node));
        self.emit_save_across_call(node, &saved);
        if !inlined && self.graph.slow_paths_initializing_frame.contains(&node) {
            let initialized = self.masm.new_label();
            self.branch_if_frame_initialized(initialized);
            let stub = *self
                .frame_initialization_stub
                .get_or_insert_with(|| self.masm.new_label());
            self.masm.call(stub);
            self.masm.bind(initialized);
        }
        self.leave_frame = self.leave_frame_of(node).map(|node| super::LeaveFrame {
            node,
            restore: saved
                .iter()
                .enumerate()
                .map(|(index, register)| (*register, self.locals.saves + 8 * index as u32))
                .collect(),
            restore_floats: Some(node),
        });
        // NB: In an inlined callee, the slow path runs in the published
        //     frames of the inlined calls.
        let (published, registers) = self.emit_publish_frames(node, &saved)?;
        let outputs = self.emit_slow_path_call_with_inputs(node, &registers)?;
        if let Some(output) = output {
            match (slow_path.opcode, outputs.as_slice()) {
                // NB: The slow path writes the this value register.
                (OpCode::ResolveThisBinding, []) => {
                    let this_value = self.slot_address(crate::bytecode::THIS_VALUE_REGISTER)?;
                    self.masm.load64(output, &this_value);
                }
                // NB: Outputs after the first stay in the record, for `SlowPathOutput` nodes.
                (_, [super::OutputSource::Register(register), ..]) => self.masm.move64(output, *register),
                (_, [super::OutputSource::Record(offset), ..]) => {
                    let record = self.local_address(*offset);
                    self.masm.load64(output, &record);
                }
                // NB: The value of a conditional jump is the control word.
                (_, []) => self.masm.move64(output, M::RETURN_GPRS[0]),
            }
        }
        self.emit_pop_published_frames(published);
        self.emit_restore_registers(&saved, Some(self.allocation.node(node).live_gprs));
        self.emit_restore_floats(node, Some(self.allocation.node(node).live_fprs));
        Ok(())
    }

    /// Pushes the frame of each inlined call the frame state of `node` is
    /// in, from the outside in, uninitialized, with its headers: the `this`
    /// value and the arguments (Header translation, see `SiteKind::Publish`).
    /// Publishing can use any caller-saved register since the saves area holds all inputs,
    /// frame state values and live registers that would be clobbered.
    fn emit_published_frames(&mut self, node: NodeId, saved: &[Gpr]) -> Result<(), CompileFailure> {
        let mut registers = slow_path_saved_registers::<M>().iter();
        let temps: [Gpr; 5] = core::array::from_fn(|_| registers.next().unwrap());
        let scratch = self.pinned.scratch;

        let frame_state = self
            .graph
            .node(node)
            .frame_state
            .expect("fast paths have a frame state");
        // NB: Frame state values are listed innermost frame first.
        let graph = self.graph;
        let locations = self.allocation.node(node).exit_values;
        let depth = graph.frame_state_chain(frame_state).count();
        // The frame state at `level` of the chain, with its values: their slots, locations and representations.
        let frame_at = |level: usize| {
            let start: usize = graph
                .frame_state_chain(frame_state)
                .take(level)
                .map(|id| graph.frame_state(id).values.len())
                .sum();
            let id = graph
                .frame_state_chain(frame_state)
                .nth(level)
                .expect("the level is in the chain");
            let frame = graph.frame_state(id);
            let values = frame.values.iter().enumerate().map(move |(index, (slot, value))| {
                let (_, location) = *locations
                    .get(start + index)
                    .expect("every frame state value has a location");
                let repr = graph.node(*value).repr.unwrap_or(Repr::Tagged);
                (*slot, location, repr)
            });
            (frame, values)
        };
        let mut clobbered = false;
        // NB: The new target of the frame of the level above.
        let mut new_target = None;
        for level in (0..depth).rev() {
            if level + 1 < depth {
                let (caller, _) = frame_at(level + 1);
                let (callee, mut values) = frame_at(level);
                let call = self.decoded(caller.executable, caller.pc)?;
                let callee_function = self.snapshot.executables[callee.executable as usize]
                    .function
                    .map(|function| function.function);
                let (argument_count, construct) = match call.instruction {
                    crate::bytecode::Instruction::Call { argument_count, .. } => {
                        new_target = None;
                        (argument_count, false)
                    }
                    crate::bytecode::Instruction::CallConstruct { argument_count, .. } => {
                        new_target = callee_function;
                        (argument_count, true)
                    }
                    // NB: The super() of a derived constructor constructs
                    //     with the derived constructor's new target.
                    crate::bytecode::Instruction::SuperCall { argument_count, .. } if new_target.is_some() => {
                        (argument_count, true)
                    }
                    // NB: Frame states at it list how many arguments it passes
                    //     on.
                    crate::bytecode::Instruction::SuperCallWithForwardedArguments { .. } if new_target.is_some() => {
                        (0, true)
                    }
                    crate::bytecode::Instruction::CallFieldInitializer { .. } => {
                        new_target = None;
                        (0, false)
                    }
                    // NB: Property gets and sets call inlined getters and
                    //     setters.
                    crate::bytecode::Instruction::GetById { .. } | crate::bytecode::Instruction::PutById { .. } => {
                        new_target = None;
                        (
                            u32::from(matches!(call.instruction, crate::bytecode::Instruction::PutById { .. })),
                            false,
                        )
                    }
                    _ => {
                        return Err(CompileFailure::InvalidBytecode {
                            pc: caller.pc,
                            reason: "inlined call is no Call",
                        });
                    }
                };
                let crate::code::ResumeMode::ResumeAfter { dst } = caller.mode else {
                    unreachable!("callers of inlined calls resume after them");
                };
                let this = temps[3];
                // NB: Writing `closure` and `this` clobbers caller-saved registers,
                //     which frame state values may live in, so these two read
                //     from the saves area, which holds all of them.
                // NB: A frame of an inlined closure runs the closure that was
                //     called.
                let closure = match values.clone().find(|(slot, _, _)| *slot == crate::ir::CALLEE_SLOT) {
                    Some((_, location, repr)) => {
                        let closure = temps[4];
                        self.emit_frame_value(closure, location, repr, saved, true);
                        self.emit_unbox_cell(closure, closure);
                        Some(closure)
                    }
                    None => None,
                };
                match values.find(|(slot, _, _)| *slot == crate::bytecode::THIS_VALUE_REGISTER) {
                    Some((_, location, repr)) => self.emit_frame_value(this, location, repr, saved, true),
                    None => self.masm.move_imm64(this, value::EMPTY),
                }
                self.emit_push_inline_frame(
                    callee.executable,
                    caller.pc,
                    call.next_pc(),
                    dst,
                    caller.passed_argument_count.unwrap_or(argument_count),
                    construct.then_some(new_target).flatten(),
                    this,
                    closure,
                    [temps[0], temps[1], temps[2]],
                )?;
                clobbered = true;
            }
            if level + 1 == depth {
                continue;
            }
            let (frame, values) = frame_at(level);
            let arguments_base = self.snapshot.executables[frame.executable as usize]
                .layout
                .arguments_base();
            for (slot, location, repr) in values {
                if slot == crate::ir::CALLEE_SLOT {
                    continue;
                }
                if slot != crate::bytecode::THIS_VALUE_REGISTER && slot < arguments_base {
                    continue;
                }
                // NB: The arguments object the code never created is only
                //     created if the slow path leaves the code (see
                //     `Codegen::leave_arguments`).
                if let Location::Constant(bits, _) = location
                    && repr == Repr::Tagged
                    && value::virtual_arguments_kind(bits).is_some()
                {
                    continue;
                }
                let address = self.slot_address(slot)?;
                if let Location::Constant(bits, _) = location {
                    let boxed_repr = if repr == Repr::Pointer {
                        Repr::Pointer
                    } else {
                        Repr::Tagged
                    };
                    self.store_constant(&address, value::boxed_constant(bits, repr), boxed_repr);
                    continue;
                }
                self.emit_frame_value(scratch, location, repr, saved, clobbered);
                self.masm.store64(&address, scratch);
            }
        }
        Ok(())
    }

    /// Loads the boxed value of a frame state value at `location` into
    /// `dst`. Once `clobbered`, the `saved` registers hold what they held at
    /// the node in the saves area.
    fn emit_frame_value(&mut self, dst: Gpr, location: Location, repr: Repr, saved: &[Gpr], clobbered: bool) {
        match location {
            Location::Register(register) => match saved.iter().position(|saved| saved.0 == register) {
                Some(index) if clobbered => {
                    let address = self.save_address(index);
                    self.masm.load64(dst, &address);
                    self.emit_box(dst, dst, repr);
                }
                _ => self.emit_box_register(dst, register, repr),
            },
            Location::Stack(spill) => {
                let spill = self.spill_address(spill);
                self.masm.load64(dst, &spill);
                self.emit_box(dst, dst, repr);
            }
            Location::Constant(bits, _) => {
                let boxed_repr = if repr == Repr::Pointer {
                    Repr::Pointer
                } else {
                    Repr::Tagged
                };
                self.move_constant(dst, value::boxed_constant(bits, repr), boxed_repr);
            }
            Location::Frame(slot) => self.emit_load_frame_home(dst, slot),
        }
    }
}
