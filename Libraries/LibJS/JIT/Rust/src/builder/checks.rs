/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Checks and conversions built as IR: a tag test on the operand handles
//! the common case inline, and a cold block calls the instruction's slow
//! path for everything else (see `Op::CallSlowPath`).
//!
//! The throwing checks only take their slow path where they throw, so their
//! cold blocks end there, and the code after them knows the check passed.
//! Conversions rejoin with the slow path's result.

use super::Flow;
use super::GenericInfo;
use super::GraphBuilder;
use super::SlotState;
use super::environments::InitializationCheck;
use crate::CompileFailure;
use crate::bytecode::Instruction;
use crate::bytecode::OpCode;
use crate::bytecode::Operand;
use crate::bytecode::THIS_VALUE_REGISTER;
use crate::code::ExitKind;
use crate::code::Repr;
use crate::ir::BlockId;
use crate::ir::BranchCondition;
use crate::ir::ElementsKind;
use crate::ir::FrameStateId;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::value;
use ak::ZoneVec;

impl<'a> GraphBuilder<'a, '_> {
    /// Builds an instruction whose handling is `Handling::Expanded`.
    pub(super) fn build_expanded(
        &mut self,
        instruction: &Instruction,
        info: GenericInfo,
    ) -> Result<Flow, CompileFailure> {
        match *instruction {
            Instruction::GetBinding { dst, cache, .. } => {
                self.build_get_binding(dst, cache, super::environments::BindingRead::Checked)
            }
            Instruction::SetLexicalBinding { src, cache } => {
                self.build_store_binding(src, cache, InitializationCheck::Required)
            }
            Instruction::ThrowIfTDZ { src } => {
                let value = self.read(src)?;
                let initialized = self.check_initialized(value)?;
                // NB: The operand can be a copy of the local that is checked, when the frame is too large for
                //     instructions to name the local.
                for slot in &mut self.frame.slots {
                    if slot.node == value {
                        slot.node = initialized;
                    }
                }
                Ok(Flow::Continue)
            }
            Instruction::ThrowIfNotObject { src } => {
                let value = self.read(src)?;
                self.build_throwing_check(BranchCondition::Object, &[value], false)
            }
            Instruction::ThrowIfNullish { src } => {
                let value = self.read(src)?;
                self.build_throwing_check(BranchCondition::Nullish, &[value], true)
            }
            Instruction::ToObject { dst, value } => self.build_conversion(BranchCondition::Object, true, dst, value),
            Instruction::ToLength { dst, value } => {
                self.build_conversion(BranchCondition::NonNegativeInt32, true, dst, value)
            }
            Instruction::ToPrimitiveWithStringHint { dst, value } => {
                self.build_conversion(BranchCondition::Object, false, dst, value)
            }
            Instruction::ResolveThisBinding => self.build_resolve_this_binding(),
            Instruction::GetIterator { iterable, mode, .. } => {
                match self.try_build_get_iterator(instruction, iterable, mode)? {
                    Some(flow) => Ok(flow),
                    None => self.build_generic(instruction, info),
                }
            }
            Instruction::IteratorStep {
                iterator_object,
                iterator_next,
                iterator_done,
                ..
            } => self.build_iterator_step(
                instruction,
                iterator_object,
                iterator_next,
                iterator_done,
                |[_, iterator, done]| [iterator, done],
            ),
            Instruction::IteratorNextUnpack {
                iterator_object,
                iterator_next,
                iterator_done,
                ..
            } => self.build_iterator_step(instruction, iterator_object, iterator_next, iterator_done, |outputs| {
                outputs
            }),
            Instruction::GetObjectPropertyIterator { object, .. } => self.build_get_object_property_iterator(object),
            Instruction::ObjectPropertyIteratorNext {
                dst_value,
                receiver,
                keys,
                cursor,
                ..
            } => self.build_object_property_iterator_next(dst_value, receiver, keys, cursor),
            Instruction::GetByValue { .. } => self.build_get_by_value(instruction, info),
            Instruction::PutByValue { .. } => self.build_put_by_value(instruction, info),
            Instruction::GetLength { .. } => self.build_get_length(instruction),
            Instruction::ConcatString { dst, src } => self.build_concat_string(instruction, info, dst, src),
            Instruction::GetById { .. } => self.build_get_by_id(instruction),
            Instruction::PutById { .. } => self.build_put_by_id(instruction),
            Instruction::DefineField { .. } => self.build_define_field(instruction),
            Instruction::IteratorClose { .. } => self.build_iterator_close(instruction),
            Instruction::GetGlobal { .. } => self.build_get_global(instruction),
            Instruction::SetGlobal { .. } => self.build_set_global(instruction),
            Instruction::ExpRhsInt32 { dst, lhs, rhs, .. } => {
                self.build_exp_rhs_int32(instruction, info, dst, lhs, rhs)
            }
            _ => match super::speculation::Operation::of(instruction) {
                Some(operation) => self.build_operation(instruction, info, operation),
                None => unreachable!("{} is not built expanded", instruction.opcode().name()),
            },
        }
    }

    /// Ends the current block with a branch on `condition` of `inputs` to a
    /// cold block that runs the instruction's slow path, which throws, where
    /// the condition is `throws_when`, and continues in a new block otherwise.
    pub(super) fn build_throwing_check(
        &mut self,
        condition: BranchCondition,
        inputs: &[NodeId],
        throws_when: bool,
    ) -> Result<Flow, CompileFailure> {
        let frame_state = self.eager_frame_state();
        let slow_path_inputs = self.slow_path_inputs()?;
        let (next, cold) = self.branch_with_cold_side(condition, inputs, !throws_when);
        self.block = cold;
        self.emit_call_slow_path(&slow_path_inputs, frame_state, None);
        self.release_node_list(slow_path_inputs);
        self.set_control(Op::Unreachable, &[]);
        self.block = next;
        Ok(Flow::Continue)
    }

    /// `value`, the value of a binding or local variable, refined to be
    /// initialized. Where it is not, the code exits for the interpreter to
    /// throw, or the instruction's slow path throws if such an exit was taken
    /// there before, or if the value is known to be uninitialized.
    pub(super) fn check_initialized(&mut self, value: NodeId) -> Result<NodeId, CompileFailure> {
        if self.graph.constant_value(value) != Some(value::EMPTY) && self.may_speculate(ExitKind::Uninitialized) {
            return Ok(self.emit_checked(Op::CheckInitialized, &[value], None));
        }
        let empty = self.constant(value::EMPTY);
        let condition = BranchCondition::TaggedEquals { equal: true };
        self.build_throwing_check(condition, &[value, empty], true)?;
        Ok(self.refine(condition, false, &[value, empty]))
    }

    /// Writes `src` to `dst` where `condition` of it is `unchanged_when`, and
    /// the result of the instruction's slow path, in a cold block, otherwise.
    fn build_conversion(
        &mut self,
        condition: BranchCondition,
        unchanged_when: bool,
        dst: Operand,
        src: Operand,
    ) -> Result<Flow, CompileFailure> {
        let frame_state = self.eager_frame_state();
        let value = self.read(src)?;
        let slow_path_inputs = self.slow_path_inputs()?;
        let (hot, cold) = self.branch_with_cold_side(condition, &[value], unchanged_when);
        self.block = cold;
        let converted = self.emit_call_slow_path(&slow_path_inputs, frame_state, Some(Repr::Tagged));
        self.release_node_list(slow_path_inputs);
        self.join_blocks(&[hot, cold]);
        let result = self.add_phi(&[value, converted]);
        self.write(dst, result)?;
        Ok(Flow::Continue)
    }

    /// `ResolveThisBinding`: the this value register holds the this value
    /// once it is resolved, and the empty value before.
    fn build_resolve_this_binding(&mut self) -> Result<Flow, CompileFailure> {
        let this_register = Operand::from_raw(THIS_VALUE_REGISTER);
        let slot = self
            .function
            .layout
            .tracked_index(this_register)
            .expect("the this value register is tracked");
        let known = self.graph.constant_value(self.frame.slots[slot].node);
        // NB: An inlined callee's `this` is bound by its caller, or empty if
        //     the callee never reads it.
        if self.function.is_virtual() && known != Some(value::EMPTY) {
            return Ok(Flow::Continue);
        }
        if known.is_some_and(|bits| bits != value::EMPTY) {
            return Ok(Flow::Continue);
        }
        let frame_state = self.eager_frame_state();
        let this_value = self.read(this_register)?;
        // NB: The slow path writes the this value it resolves to the frame, so frame memory holds the result where it
        //     held the this value before.
        let in_sync = self.frame.slots[slot].in_sync;
        let empty = self.constant(value::EMPTY);
        let (hot, cold) = self.branch_with_cold_side(
            BranchCondition::TaggedEquals { equal: true },
            &[this_value, empty],
            false,
        );
        self.block = cold;
        // NB: The slow path's value is the this value it resolved.
        let resolved = self.emit_call_slow_path(&[], frame_state, Some(Repr::Tagged));
        self.join_blocks(&[hot, cold]);
        let result = self.add_phi(&[this_value, resolved]);
        self.frame.slots[slot] = SlotState { node: result, in_sync };
        Ok(Flow::Continue)
    }

    /// A new block after `source`, which branches to it.
    pub(super) fn add_block_after(&mut self, source: BlockId) -> BlockId {
        let block = self.start_new_block(&[source]);
        self.block = source;
        block
    }

    /// A new cold block after `source`, which branches to it.
    pub(super) fn add_cold_block(&mut self, source: BlockId) -> BlockId {
        let block = self.add_block_after(source);
        self.graph.blocks[block.index()].is_cold = true;
        block
    }

    /// Ends `predecessors` with jumps to a new block, in which building
    /// continues. Phis of the new block take their inputs in the order of
    /// `predecessors`.
    pub(super) fn join_blocks(&mut self, predecessors: &[BlockId]) -> BlockId {
        let join = self.start_new_block(predecessors);
        for &block in predecessors {
            self.block = block;
            self.set_control(Op::Jump { target: join }, &[]);
        }
        self.block = join;
        join
    }

    /// The values of the operands the slow path of the instruction being
    /// built reads, in the order of its layout (see
    /// `bytecode::slow_path_layout()`), with the empty value for absent
    /// ones: the inputs of its `CallSlowPath` node. Read before the
    /// instruction branches, so that the values are in the abstract frame
    /// on every path. The list is to give back with `release_node_list()`.
    pub(super) fn slow_path_inputs(&mut self) -> Result<ZoneVec<'a, NodeId>, CompileFailure> {
        let operands = self.slow_path_operands()?;
        self.read_slow_path_inputs(operands)
    }

    fn opcode(&self) -> OpCode {
        self.function.instructions[self.function.instruction_index]
            .instruction
            .opcode()
    }

    /// The `CallSlowPath` node of the instruction being built, with the
    /// instruction's eager frame state.
    pub(super) fn emit_call_slow_path(
        &mut self,
        inputs: &[NodeId],
        frame_state: FrameStateId,
        repr: Option<Repr>,
    ) -> NodeId {
        let node = self.emit(
            Op::CallSlowPath {
                opcode: self.opcode(),
                executable: self.function.index,
                pc: self.function.pc,
                saves_registers: true,
                call: self.generic_call_of(self.opcode()),
            },
            inputs,
            repr,
        );
        self.graph.nodes[node.index()].frame_state = Some(frame_state);
        node
    }

    /// Starts building the instruction being built as IR that branches to
    /// one cold block running its slow path, which produces a value of
    /// `repr` if the instruction writes one: the frame state and the
    /// operands of the slow path are the instruction's, before any of it
    /// ran.
    pub(super) fn start_slow_paths(&mut self, repr: Option<Repr>) -> Result<SlowPaths<'a>, CompileFailure> {
        let frame_state = self.eager_frame_state();
        let operands = self.slow_path_operands()?;
        let inputs = self.read_slow_path_inputs(operands)?;
        // NB: The value of a conditional jump's slow path is the pc it
        //     jumps to.
        let output_count = if repr.is_some() {
            operands.output_count().max(1)
        } else {
            0
        };
        Ok(SlowPaths {
            frame_state,
            inputs,
            repr,
            output_count,
            hot: ZoneVec::new_in(self.work),
            cold: ZoneVec::new_in(self.work),
            next_case: ZoneVec::new_in(self.work),
            exits: None,
        })
    }

    /// Makes the cold edges of `slow_paths` exit to the interpreter instead of
    /// running the instruction's slow path, unless such an exit was taken there
    /// before. The code after the instruction then joins no path that ran
    /// other code, so it keeps what it knew before the instruction. For
    /// instructions whose slow path only handles rare cases.
    pub(super) fn exit_instead_of_slow_path(&mut self, slow_paths: &mut SlowPaths<'a>) {
        self.exit_with_instead_of_slow_path(slow_paths, ExitKind::SlowPath);
    }

    /// Like `exit_instead_of_slow_path()`, exiting with `kind`, for
    /// instructions whose other speculations exit with `ExitKind::SlowPath`
    /// and should not go once such an exit was taken.
    pub(super) fn exit_with_instead_of_slow_path(&mut self, slow_paths: &mut SlowPaths<'a>, kind: ExitKind) {
        slow_paths.exits = self.may_speculate(kind).then_some(kind);
    }

    /// Ends the current block with a branch on `condition` of `inputs`,
    /// which continues in a new block where the condition is
    /// `continue_when`, and takes a cold edge of `slow_paths` to the
    /// instruction's slow path otherwise. Returns the refinement of the first
    /// input in the new block, for the nodes that rely on the condition.
    pub(super) fn branch_to_slow_path(
        &mut self,
        slow_paths: &mut SlowPaths<'a>,
        condition: BranchCondition,
        inputs: &[NodeId],
        continue_when: bool,
    ) -> NodeId {
        let (hot, cold) = self.branch_with_cold_side(condition, inputs, continue_when);
        slow_paths.cold.push(cold);
        self.block = hot;
        self.refine(condition, continue_when, inputs)
    }

    /// A missing element is absent only when the prototype chain supplies no indexed properties.
    pub(super) fn branch_unless_plain_array_prototype_chain(
        &mut self,
        slow_paths: &mut SlowPaths<'a>,
        address: NodeId,
    ) {
        self.embed(self.runtime.array_prototype);
        self.embed(self.runtime.object_prototype);
        self.branch_to_slow_path(slow_paths, BranchCondition::PlainArrayPrototypeChain, &[address], true);
    }

    /// `branch_to_slow_path()` unless `object` is an object with elements of
    /// `kind`.
    pub(super) fn branch_unless_elements_kind(
        &mut self,
        slow_paths: &mut SlowPaths<'a>,
        object: NodeId,
        kind: ElementsKind,
    ) -> NodeId {
        let address = self.cell_address(object);
        let condition = BranchCondition::ElementsKind(kind);
        self.branch_to_slow_path(slow_paths, condition, &[object, address], true)
    }

    /// Ends the current block with a branch on the truthiness of `value`,
    /// like a `JumpIf` of it, which continues in a new block where it is
    /// truthy, and takes cold edges of `slow_paths` to the instruction's slow
    /// path where it is falsy.
    pub(super) fn branch_to_slow_path_unless_truthy(&mut self, slow_paths: &mut SlowPaths<'a>, value: NodeId) {
        let source = self.block;
        let truthy = self.add_block_after(source);
        let falsy = self.add_cold_block(source);
        let fallback = self.add_block_after(source);
        self.assume_no_htmldda_objects();
        self.set_control(
            Op::BranchTruthy {
                if_true: truthy,
                if_false: falsy,
                fallback,
            },
            &[value],
        );
        slow_paths.cold.push(falsy);
        self.block = fallback;
        let boolean = self.emit(Op::ToBoolean, &[value], Some(Repr::Bool));
        let (fallback_truthy, fallback_falsy) = self.branch_with_cold_side(BranchCondition::Bool, &[boolean], true);
        slow_paths.cold.push(fallback_falsy);
        self.join_blocks(&[truthy, fallback_truthy]);
    }

    /// Like `branch_to_slow_path()`, where the values for which `condition`
    /// is not `continue_when` go on to the next case (see
    /// `start_next_case()`) instead, or to the slow path if there is none.
    pub(super) fn branch_to_next_case(
        &mut self,
        slow_paths: &mut SlowPaths<'a>,
        condition: BranchCondition,
        inputs: &[NodeId],
        continue_when: bool,
    ) -> NodeId {
        let (if_true, if_false) = self.branch_both_ways(condition, inputs);
        let (hot, edge) = if continue_when {
            (if_true, if_false)
        } else {
            (if_false, if_true)
        };
        slow_paths.next_case.push(edge);
        self.block = hot;
        self.refine(condition, continue_when, inputs)
    }

    /// Starts a block where the values that `branch_to_next_case()` sent on
    /// continue, in which building continues. Returns false, and starts
    /// nothing, if none did.
    pub(super) fn start_next_case(&mut self, slow_paths: &mut SlowPaths<'a>) -> bool {
        let edges = slow_paths.next_case.take();
        match edges.as_slice() {
            [] => return false,
            // NB: A single edge is the case's block itself.
            [edge] => {
                self.block = *edge;
                return true;
            }
            _ => {}
        }
        self.join_blocks(&edges);
        true
    }

    pub(super) fn start_cold_case(&mut self, slow_paths: &mut SlowPaths<'a>) -> bool {
        for edge in &slow_paths.next_case {
            self.graph.blocks[edge.index()].is_cold = true;
        }
        if !self.start_next_case(slow_paths) {
            return false;
        }
        self.graph.blocks[self.block.index()].is_cold = true;
        true
    }

    /// The refinement of the first of `inputs`, at the head of the current
    /// block, which only the edge of a branch on `condition` of `inputs`
    /// where it is `holds` reaches (see `Op::Refine`).
    pub(super) fn refine(&mut self, condition: BranchCondition, holds: bool, inputs: &[NodeId]) -> NodeId {
        let repr = self.graph.node(inputs[0]).repr;
        self.emit(Op::Refine { condition, holds }, inputs, repr)
    }

    /// Ends the current block as one of several paths that completed the
    /// instruction, with `values` like `join_paths()`
    /// takes them, to be joined with the others there. Building continues
    /// in another block.
    pub(super) fn end_hot_path(&mut self, slow_paths: &mut SlowPaths<'a>, values: &[NodeId]) {
        slow_paths.hot.push((self.block, self.work.alloc_slice_copy(values)));
    }

    /// Ends the current block with a branch on `condition` of `inputs` to a
    /// new block where it is `continue_when` and a new cold block where it is
    /// not, and returns them.
    pub(super) fn branch_with_cold_side(
        &mut self,
        condition: BranchCondition,
        inputs: &[NodeId],
        continue_when: bool,
    ) -> (BlockId, BlockId) {
        let source = self.block;
        let hot = self.add_block_after(source);
        let cold = self.add_cold_block(source);
        let (if_true, if_false) = if continue_when { (hot, cold) } else { (cold, hot) };
        self.set_control(
            Op::Branch {
                condition,
                if_true,
                if_false,
            },
            inputs,
        );
        (hot, cold)
    }

    /// Ends the current block with a branch on `condition` of `inputs` to
    /// two new blocks, and returns them: where it holds, and where not.
    pub(super) fn branch_both_ways(&mut self, condition: BranchCondition, inputs: &[NodeId]) -> (BlockId, BlockId) {
        let source = self.block;
        let if_true = self.add_block_after(source);
        let if_false = self.add_block_after(source);
        self.set_control(
            Op::Branch {
                condition,
                if_true,
                if_false,
            },
            inputs,
        );
        (if_true, if_false)
    }

    /// Branches on `conditions` of `value`, one after the other, and builds
    /// what applies where each holds with `build` (with the index of the
    /// condition, and the value refined by it) in a block of its own. Values
    /// for which none holds continue in the current block if `others`, and
    /// take a slow path otherwise. Conditions on the kind of elements also
    /// take the address of `value`.
    pub(super) fn branch_on_cases(
        &mut self,
        slow_paths: &mut SlowPaths<'a>,
        value: NodeId,
        conditions: &[BranchCondition],
        others: bool,
        mut build: impl FnMut(&mut Self, &mut SlowPaths<'a>, usize, NodeId),
    ) {
        for (index, condition) in conditions.iter().enumerate() {
            let inputs: &[NodeId] = match condition {
                BranchCondition::ElementsKind(_) => &[value, self.cell_address(value)],
                _ => &[value],
            };
            if index + 1 == conditions.len() && !others {
                let refined = self.branch_to_slow_path(slow_paths, *condition, inputs, true);
                build(self, slow_paths, index, refined);
                return;
            }
            let (matched, other) = self.branch_both_ways(*condition, inputs);
            self.block = matched;
            let refined = self.refine(*condition, true, inputs);
            build(self, slow_paths, index, refined);
            self.block = other;
        }
    }

    /// `value`, refined to not be the empty value, exiting with `kind` in a
    /// cold block where it is.
    pub(super) fn exit_if_empty(&mut self, value: NodeId, kind: ExitKind) -> NodeId {
        let empty = self.constant(value::EMPTY);
        let condition = BranchCondition::TaggedEquals { equal: true };
        let frame_state = self.eager_frame_state();
        let (hot, cold) = self.branch_with_cold_side(condition, &[value, empty], false);
        self.block = cold;
        let exit = self.set_control(Op::Exit { kind }, &[]);
        self.graph.nodes[exit.index()].frame_state = Some(frame_state);
        self.block = hot;
        self.refine(condition, false, &[value, empty])
    }

    /// `value`, refined to not be the empty value (a hole, or nothing found
    /// by a cache probe), taking a slow path where it is.
    pub(super) fn branch_if_empty(&mut self, slow_paths: &mut SlowPaths<'a>, value: NodeId) -> NodeId {
        let empty = self.constant(value::EMPTY);
        self.branch_to_slow_path(
            slow_paths,
            BranchCondition::TaggedEquals { equal: true },
            &[value, empty],
            false,
        )
    }

    /// Joins the paths that `end_hot_path()` ended with the slow paths, and
    /// returns the instruction's value, if it has one.
    pub(super) fn join_hot_paths(&mut self, slow_paths: SlowPaths<'a>) -> Option<NodeId> {
        self.join_hot_paths_with(slow_paths, |_, _| {}).first().copied()
    }

    /// Like `join_hot_paths()`, for instructions that write several
    /// operands, where `values` makes their values of the outputs of the
    /// slow path, in the slow path's block, in place of the outputs.
    pub(super) fn join_hot_paths_with(
        &mut self,
        mut slow_paths: SlowPaths<'a>,
        values: impl FnOnce(&mut Self, &mut ZoneVec<'a, NodeId>),
    ) -> &'a [NodeId] {
        let (block, hot_values) = slow_paths.take_last_hot_path();
        self.block = block;
        self.join_paths(slow_paths, hot_values, values)
    }

    /// Ends the current block, the blocks of `end_hot_path()` and the cold
    /// blocks of `slow_paths` with jumps to a new block, in which building
    /// continues. Returns the instruction's value there: the phi of `value`,
    /// its value in the current block, and the slow paths' values.
    pub(super) fn join_slow_paths(&mut self, slow_paths: SlowPaths<'a>, value: Option<NodeId>) -> Option<NodeId> {
        self.join_paths(slow_paths, value.as_slice(), |_, _| {})
            .first()
            .copied()
    }

    /// Joins the paths of an instruction like `join_slow_paths()` and writes its value to `dst`, which completes it.
    pub(super) fn finish(
        &mut self,
        slow_paths: SlowPaths<'a>,
        value: NodeId,
        dst: Operand,
    ) -> Result<Flow, CompileFailure> {
        let value = self
            .join_slow_paths(slow_paths, Some(value))
            .expect("a value on the hot path has a phi");
        self.write(dst, value)?;
        Ok(Flow::Continue)
    }

    /// Like `join_slow_paths()`, for an instruction that writes several
    /// operands: `values` are their values in the current block, in the
    /// order of the slow path's outputs, `slow_values` makes them of the
    /// outputs of the slow path, in its block, in place of the outputs, and
    /// this returns their phis.
    pub(super) fn join_paths(
        &mut self,
        mut slow_paths: SlowPaths<'a>,
        values: &[NodeId],
        slow_values: impl FnOnce(&mut Self, &mut ZoneVec<'a, NodeId>),
    ) -> &'a [NodeId] {
        let mut predecessors = ZoneVec::with_capacity_in(slow_paths.hot.len() + 2, self.work);
        predecessors.extend(slow_paths.hot.iter().map(|(block, _)| *block));
        predecessors.push(self.block);
        // NB: Values that no case took take the slow path.
        for edge in slow_paths.next_case.take() {
            self.graph.blocks[edge.index()].is_cold = true;
            slow_paths.cold.push(edge);
        }
        let slow = self.build_slow_path(&slow_paths).map(|mut outputs| {
            slow_values(self, &mut outputs);
            (self.block, outputs)
        });
        predecessors.extend(slow.as_ref().map(|(block, _)| *block));
        self.join_blocks(&predecessors);
        assert!(
            values.is_empty() || values.len() == slow_paths.output_count,
            "the slow path writes the same operands"
        );
        let mut inputs = self.node_list();
        let mut phis = ZoneVec::with_capacity_in(values.len(), self.work);
        for (index, &value) in values.iter().enumerate() {
            inputs.clear();
            inputs.extend(slow_paths.hot.iter().map(|(_, values)| values[index]));
            inputs.push(value);
            inputs.extend(slow.as_ref().map(|(_, outputs)| outputs[index]));
            if inputs.iter().all(|input| *input == inputs[0]) {
                phis.push(inputs[0]);
                continue;
            }
            let repr = self.graph.node(value).repr;
            let phi = self.add_phi(&inputs);
            self.graph.nodes[phi.index()].repr = repr;
            phis.push(phi);
        }
        self.release_node_list(inputs);
        self.release_node_list(slow_paths.inputs);
        phis.into_slice()
    }

    /// Writes the values joined after a successful instruction in its declared output order.
    pub(super) fn write_joined_outputs(&mut self, values: &[NodeId]) -> Result<Flow, CompileFailure> {
        let instruction = &self.function.instructions[self.function.instruction_index].instruction;
        let mut values = values.iter();
        let mut result = Ok(());
        instruction.for_each_operand(|operand, role| {
            if role.is_written() {
                let value = *values.next().expect("each output has a joined value");
                result = result.and_then(|()| self.write(operand, value));
            }
        });
        assert!(values.next().is_none(), "each joined value has an output");
        result.map(|()| Flow::Continue)
    }

    /// The block running the slow path of `slow_paths`, which every cold
    /// edge they took jumps to, with the operands the slow path wrote, if
    /// any edge was taken. The current block is that block.
    fn build_slow_path(&mut self, slow_paths: &SlowPaths<'a>) -> Option<ZoneVec<'a, NodeId>> {
        if let Some(kind) = slow_paths.exits {
            for edge in &slow_paths.cold {
                self.block = *edge;
                let exit = self.set_control(Op::Exit { kind }, &[]);
                self.graph.nodes[exit.index()].frame_state = Some(slow_paths.frame_state);
            }
            return None;
        }
        let slow = match slow_paths.cold.as_slice() {
            [] => return None,
            [edge] => *edge,
            edges => {
                let slow = self.join_blocks(edges);
                self.graph.blocks[slow.index()].is_cold = true;
                slow
            }
        };
        self.block = slow;
        // NB: Reading the operands again cannot fail where reading them for the slow path did.
        let native_call = match slow_paths.output_count {
            1 => self.try_native_call_in_slow_path().ok().flatten(),
            _ => None,
        };
        let call = native_call
            .unwrap_or_else(|| self.emit_call_slow_path(&slow_paths.inputs, slow_paths.frame_state, slow_paths.repr));
        let mut outputs = ZoneVec::with_capacity_in(slow_paths.output_count.max(1), self.work);
        outputs.push(call);
        for index in 1..slow_paths.output_count {
            let index = u8::try_from(index).expect("slow paths have few outputs");
            outputs.push(self.emit(Op::SlowPathOutput { index }, &[call], Some(Repr::Tagged)));
        }
        Some(outputs)
    }
}

/// The paths of an instruction built as IR so far: the cold edges to its
/// slow path, the other paths that completed it, and what the slow path
/// takes (see `GraphBuilder::start_slow_paths()`).
pub(in crate::builder) struct SlowPaths<'a> {
    frame_state: FrameStateId,
    inputs: ZoneVec<'a, NodeId>,
    repr: Option<Repr>,
    /// How many operands the slow path writes.
    output_count: usize,
    /// The other blocks that completed the instruction (see
    /// `GraphBuilder::end_hot_path()`), with their values.
    hot: ZoneVec<'a, (BlockId, &'a [NodeId])>,
    /// The cold edges taken so far, which all jump to one block running the
    /// slow path (see `GraphBuilder::build_slow_path()`).
    cold: ZoneVec<'a, BlockId>,
    /// The edges that `GraphBuilder::branch_to_next_case()` took since the
    /// last case started.
    next_case: ZoneVec<'a, BlockId>,
    /// The kind of exit the cold edges take instead, if they exit (see
    /// `GraphBuilder::exit_instead_of_slow_path()`).
    exits: Option<ExitKind>,
}

impl<'a> SlowPaths<'a> {
    /// The last path that `GraphBuilder::end_hot_path()` ended, which no
    /// longer is one of them.
    pub(in crate::builder) fn take_last_hot_path(&mut self) -> (BlockId, &'a [NodeId]) {
        self.hot.pop().expect("a path completed the instruction")
    }
}
