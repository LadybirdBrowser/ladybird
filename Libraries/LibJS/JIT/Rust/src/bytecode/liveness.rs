/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Per-instruction liveness of a frame's registers, locals and arguments.
//!
//! Sets are indexed by `FrameLayout::tracked_index()`. Constants are read-only
//! and never live. The reserved registers (accumulator, exception, this value,
//! return value and saved lexical environment) are always live, since some
//! instructions read or write them implicitly. So are the arguments of a
//! function with a legacy `arguments`, which the code it calls can read.
//!
//! An instruction inside an exception handler range may throw before writing
//! its outputs, so everything live into the handler is live into, and out of,
//! every such instruction.

use super::DecodedInstruction;
use super::FrameLayout;
use super::RESERVED_REGISTER_COUNT;
use super::cfg::BasicBlock;
use super::cfg::Cfg;
use ak::Zone;
use ak::ZoneBitSet;
use ak::ZoneVec;

/// The live set after every this many instructions of a block, counted from its end, is kept, and the sets of the
/// instructions in between are computed again from it when asked for.
const CHECKPOINT_INTERVAL: usize = 64;

#[derive(Debug, Clone)]
pub struct Liveness<'w> {
    transfers: Transfers<'w>,
    variables: Option<Variables<'w>>,
    /// The block of each instruction.
    block_of_instruction: ZoneVec<'w, u32>,
    /// For each instruction, the index into `checkpoints` of the nearest one at or after it in its block, which holds
    /// the instruction index and the slots live out of it.
    checkpoint_of_instruction: ZoneVec<'w, u32>,
    checkpoints: ZoneVec<'w, (usize, ZoneBitSet<'w>)>,
}

/// The slots that are live where a debugger reads them.
#[derive(Debug, Clone)]
struct Variables<'w> {
    ranges: &'w [(u32, u32, u32)],
    instruction_offsets: ZoneVec<'w, u32>,
    /// The first instruction of each block.
    block_starts: ZoneVec<'w, usize>,
}

/// What turns the slots live out of an instruction into those live into it.
#[derive(Debug, Clone)]
struct Transfers<'w> {
    always_live: ZoneBitSet<'w>,
    block_live_in: ZoneVec<'w, ZoneBitSet<'w>>,
    /// The exception handler of each block.
    exception_handlers: ZoneVec<'w, Option<usize>>,
    /// The slots each instruction writes and then reads: those of instruction `i` are at
    /// `slots[slot_starts[i].0..slot_starts[i].1]` and `slots[slot_starts[i].1..slot_starts[i + 1].0]`.
    slots: ZoneVec<'w, u32>,
    slot_starts: ZoneVec<'w, (u32, u32)>,
}

impl<'w> Liveness<'w> {
    /// The liveness of the slots of `instructions`, with its data in `work`. For code compiled for a debugger,
    /// `variable_ranges` has slots with the offsets of the bytecode where it reads them: they are live there, and
    /// arguments everywhere, whether or not anything reads them anymore.
    pub fn compute(
        instructions: &[DecodedInstruction],
        cfg: &Cfg<'_>,
        layout: &FrameLayout,
        has_legacy_arguments: bool,
        variable_ranges: Option<&'w [(u32, u32, u32)]>,
        work: &'w Zone,
    ) -> Self {
        let slot_count = layout.tracked_slot_count();
        let mut always_live = ZoneBitSet::new_in(slot_count, work);
        always_live.insert_range(0..(RESERVED_REGISTER_COUNT.min(layout.registers_and_locals_count) as usize));
        if has_legacy_arguments || variable_ranges.is_some() {
            always_live.insert_range(layout.registers_and_locals_count as usize..slot_count);
        }

        let mut slots = ZoneVec::new_in(work);
        let mut slot_starts = ZoneVec::with_capacity_in(instructions.len() + 1, work);
        for instruction in instructions {
            let start = slots.len() as u32;
            for_each_written_slot(instruction, layout, |slot| slots.push(slot as u32));
            let reads_start = slots.len() as u32;
            for_each_read_slot(instruction, layout, |slot| slots.push(slot as u32));
            slot_starts.push((start, reads_start));
        }
        slot_starts.push((slots.len() as u32, slots.len() as u32));

        // Upward exposed uses and definitions of each block.
        let mut block_uses = ZoneVec::with_capacity_in(cfg.blocks.len(), work);
        let mut block_definitions = ZoneVec::with_capacity_in(cfg.blocks.len(), work);
        for block in &cfg.blocks {
            let mut uses = ZoneBitSet::new_in(slot_count, work);
            let mut definitions = ZoneBitSet::new_in(slot_count, work);
            for index in block.instructions.clone().rev() {
                let (written, read) = instruction_slots(&slots, &slot_starts, index);
                for slot in written {
                    uses.remove(*slot as usize);
                    definitions.insert(*slot as usize);
                }
                for slot in read {
                    uses.insert(*slot as usize);
                }
            }
            block_uses.push(uses);
            block_definitions.push(definitions);
        }

        // Iterate to a fixed point, visiting blocks in post order so that most
        // successors are processed before their predecessors.
        let mut block_live_in = ZoneVec::from_elem_in(always_live.clone(), cfg.blocks.len(), work);
        let mut unreachable = ZoneVec::new_in(work);
        if cfg.reverse_post_order.len() != cfg.blocks.len() {
            unreachable.extend((0..cfg.blocks.len()).filter(|&block| cfg.blocks[block].rpo_number.is_none()));
        }
        let mut live_in = ZoneBitSet::new_in(slot_count, work);
        let mut changed = true;
        while changed {
            changed = false;
            for &block_index in cfg.reverse_post_order.iter().rev().chain(unreachable.iter()) {
                let block = &cfg.blocks[block_index];
                block_live_out(block, &block_live_in, &always_live, &mut live_in);
                live_in.subtract(&block_definitions[block_index]);
                live_in.union_with(&block_uses[block_index]);
                if let Some(handler) = block.exception_handler {
                    live_in.union_with(&block_live_in[handler]);
                }
                live_in.union_with(&always_live);
                // In postorder a successor comes before its predecessors except at
                // a back edge. Only a change at the head of one can make us
                // revisit a block. Unreachable blocks have no such order.
                if block_live_in[block_index].union_with(&live_in)
                    && (block.is_loop_header() || block.rpo_number.is_none())
                {
                    changed = true;
                }
            }
        }

        // NB: Keeping the sets of every instruction would take memory (and time) quadratic in the size of code that
        //     keeps many slots live over many instructions, like a large array literal of arrays.
        let transfers = Transfers {
            always_live,
            block_live_in,
            exception_handlers: ZoneVec::from_iter_in(cfg.blocks.iter().map(|block| block.exception_handler), work),
            slots,
            slot_starts,
        };
        let mut block_of_instruction = ZoneVec::from_elem_in(0, instructions.len(), work);
        let mut checkpoint_of_instruction = ZoneVec::from_elem_in(0, instructions.len(), work);
        let mut checkpoints = ZoneVec::new_in(work);
        let mut live = live_in;
        for (block_index, block) in cfg.blocks.iter().enumerate() {
            block_live_out(block, &transfers.block_live_in, &transfers.always_live, &mut live);
            let mut end = block.instructions.end;
            while end > block.instructions.start {
                let start = block.instructions.start.max(end.saturating_sub(CHECKPOINT_INTERVAL));
                let range = start..end;
                block_of_instruction[range.clone()].fill(block_index as u32);
                checkpoint_of_instruction[range.clone()].fill(checkpoints.len() as u32);
                checkpoints.push((end - 1, live.clone()));
                // Only walk these instructions if we need the live set for an earlier checkpoint.
                if start == block.instructions.start {
                    break;
                }
                transfers.transfer(range, block_index, &mut live);
                end = start;
            }
        }
        let variables = variable_ranges.map(|ranges| Variables {
            ranges,
            instruction_offsets: ZoneVec::from_iter_in(instructions.iter().map(|instruction| instruction.pc), work),
            block_starts: ZoneVec::from_iter_in(cfg.blocks.iter().map(|block| block.instructions.start), work),
        });
        Self {
            transfers,
            variables,
            block_of_instruction,
            checkpoint_of_instruction,
            checkpoints,
        }
    }

    /// Makes `live` the slots live before the instruction with the given index executes. `live` keeps its memory where
    /// they fit.
    pub fn live_in(&self, instruction_index: usize, live: &mut ZoneBitSet<'w>) {
        let block = self.block_of_instruction[instruction_index];
        if instruction_index != 0 && self.block_of_instruction[instruction_index - 1] == block {
            // Within a block one instruction's live inputs are the previous instruction's live outputs.
            self.read_slots_live_out(instruction_index - 1, live);
        } else {
            // We already computed the live set at the start of the block.
            live.clone_from(&self.transfers.block_live_in[block as usize]);
        }
        self.add_variables_in_scope(instruction_index, live);
    }

    /// Makes `live` the slots live after the instruction with the given index executes, including slots live into its
    /// exception handler. `live` keeps its memory where they fit.
    pub fn live_out(&self, instruction_index: usize, live: &mut ZoneBitSet<'w>) {
        self.read_slots_live_out(instruction_index, live);
        self.add_variables_in_scope(instruction_index, live);
    }

    /// Adds the variables that a debugger shows at the instruction, and at the start of the exception handlers that it
    /// may continue at.
    fn add_variables_in_scope(&self, instruction_index: usize, live: &mut ZoneBitSet<'w>) {
        let Some(variables) = &self.variables else {
            return;
        };
        let mut instruction_index = instruction_index;
        // NB: Handlers are in the ranges of the handlers around them only, so this ends.
        for _ in 0..variables.block_starts.len() {
            let offset = variables.instruction_offsets[instruction_index];
            for (slot, start, end) in variables.ranges {
                if (*start..*end).contains(&offset) {
                    live.insert(*slot as usize);
                }
            }
            let block = self.block_of_instruction[instruction_index] as usize;
            let Some(handler) = self.transfers.exception_handlers[block] else {
                return;
            };
            instruction_index = variables.block_starts[handler];
        }
    }

    /// Like `live_out()`, without the variables that only a debugger reads.
    fn read_slots_live_out(&self, instruction_index: usize, live: &mut ZoneBitSet<'w>) {
        let block = self.block_of_instruction[instruction_index];
        let (checkpoint_index, checkpoint) =
            &self.checkpoints[self.checkpoint_of_instruction[instruction_index] as usize];
        live.clone_from(checkpoint);
        if instruction_index < *checkpoint_index {
            self.transfers
                .transfer(instruction_index + 1..*checkpoint_index + 1, block as usize, live);
        }
    }
}

impl<'w> Transfers<'w> {
    fn transfer(&self, instructions: core::ops::Range<usize>, block: usize, live: &mut ZoneBitSet<'w>) {
        for index in instructions.rev() {
            self.transfer_slots(index, live);
        }
        self.add_slots_live_throughout(block, live);
    }

    fn transfer_slots(&self, index: usize, live: &mut ZoneBitSet<'w>) {
        let (written, read) = instruction_slots(&self.slots, &self.slot_starts, index);
        for slot in written {
            live.remove(*slot as usize);
        }
        for slot in read {
            live.insert(*slot as usize);
        }
    }

    /// Adds the slots live into and out of every instruction of the block: those always live and those live into its
    /// exception handler. Transfers of several instructions in a row need to add them only once, at the end.
    fn add_slots_live_throughout(&self, block: usize, live: &mut ZoneBitSet<'w>) {
        if let Some(handler) = self.exception_handlers[block] {
            live.union_with(&self.block_live_in[handler]);
        }
        live.union_with(&self.always_live);
    }
}

fn instruction_slots<'a>(slots: &'a [u32], slot_starts: &[(u32, u32)], index: usize) -> (&'a [u32], &'a [u32]) {
    let (start, reads_start) = slot_starts[index];
    let end = slot_starts[index + 1].0;
    (
        &slots[start as usize..reads_start as usize],
        &slots[reads_start as usize..end as usize],
    )
}

/// Makes `live_out` the slots live out of `block`.
fn block_live_out<'w>(
    block: &BasicBlock<'_>,
    block_live_in: &[ZoneBitSet<'w>],
    always_live: &ZoneBitSet<'w>,
    live_out: &mut ZoneBitSet<'w>,
) {
    live_out.clone_from(always_live);
    for successor in block.successors.iter().chain(&block.exception_handler) {
        live_out.union_with(&block_live_in[*successor]);
    }
}

fn for_each_read_slot(instruction: &DecodedInstruction, layout: &FrameLayout, mut callback: impl FnMut(usize)) {
    instruction.instruction.for_each_operand(|operand, role| {
        if role.is_read()
            && let Some(slot) = layout.tracked_index(operand)
        {
            callback(slot);
        }
    });
}

fn for_each_written_slot(instruction: &DecodedInstruction, layout: &FrameLayout, mut callback: impl FnMut(usize)) {
    instruction.instruction.for_each_operand(|operand, role| {
        if role.is_written()
            && let Some(slot) = layout.tracked_index(operand)
        {
            callback(slot);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::*;
    use crate::bytecode::Instruction;
    use crate::bytecode::Operand;

    struct Analysis {
        liveness: Liveness<'static>,
        layout: FrameLayout,
    }

    impl Analysis {
        fn new(program: &Program) -> Self {
            let layout = test_layout();
            let instructions = program.instructions();
            let cfg = program.cfg();
            Self {
                liveness: Liveness::compute(&instructions, &cfg, &layout, false, None, crate::test_zone()),
                layout,
            }
        }

        /// The live in set of an instruction, without the always live reserved registers.
        fn live_in(&self, index: usize) -> Vec<Operand> {
            let mut live = ZoneBitSet::new_in(0, crate::test_zone());
            self.liveness.live_in(index, &mut live);
            self.operands(&live)
        }

        fn live_out(&self, index: usize) -> Vec<Operand> {
            let mut live = ZoneBitSet::new_in(0, crate::test_zone());
            self.liveness.live_out(index, &mut live);
            self.operands(&live)
        }

        fn operands(&self, set: &ZoneBitSet<'_>) -> Vec<Operand> {
            for reserved in 0..RESERVED_REGISTER_COUNT as usize {
                assert!(set.contains(reserved), "reserved register {reserved} is not live");
            }
            set.iter()
                .filter(|slot| *slot >= RESERVED_REGISTER_COUNT as usize)
                .map(|slot| self.layout.operand_for_tracked_index(slot))
                .collect()
        }
    }

    #[test]
    fn straight_line() {
        let program = assemble_without_labels(vec![
            Instruction::Mov { dst: r(5), src: c(0) },
            add(r(6), r(5), a(0)),
            Instruction::Mov { dst: r(5), src: c(1) },
            Instruction::Return { value: r(6) },
        ]);
        let analysis = Analysis::new(&program);
        assert_eq!(analysis.live_in(0), [a(0)]);
        assert_eq!(analysis.live_out(0), [r(5), a(0)]);
        assert_eq!(analysis.live_in(1), [r(5), a(0)]);
        assert_eq!(analysis.live_out(1), [r(6)]);
        // The second write of r5 is dead.
        assert_eq!(analysis.live_in(2), [r(6)]);
        assert_eq!(analysis.live_out(2), [r(6)]);
        assert_eq!(analysis.live_in(3), [r(6)]);
        assert!(analysis.live_out(3).is_empty());
    }

    #[test]
    fn long_blocks_match_a_walk_over_every_instruction() {
        // NB: The sets of most instructions of a block this long are computed again from a checkpoint after them.
        let slots = [r(5), r(6), r(7), l(0), l(1)];
        let program = assemble(|_| {
            (0..3 * CHECKPOINT_INTERVAL + 5)
                .map(|index| {
                    add(
                        slots[index % 5],
                        slots[(index * 3 + 1) % 5],
                        if index % 7 == 0 {
                            a(0)
                        } else {
                            slots[(index * 2 + 3) % 5]
                        },
                    )
                })
                .chain([Instruction::Return { value: r(5) }])
                .collect()
        });
        let analysis = Analysis::new(&program);
        let instructions = program.instructions();
        let mut live = ZoneBitSet::new_in(analysis.layout.tracked_slot_count(), crate::test_zone());
        live.insert_range(0..RESERVED_REGISTER_COUNT as usize);
        for index in (0..instructions.len()).rev() {
            assert_eq!(
                analysis.live_out(index),
                analysis.operands(&live),
                "live out of {index}"
            );
            for_each_written_slot(&instructions[index], &analysis.layout, |slot| live.remove(slot));
            for_each_read_slot(&instructions[index], &analysis.layout, |slot| live.insert(slot));
            assert_eq!(analysis.live_in(index), analysis.operands(&live), "live in of {index}");
        }
    }

    #[test]
    fn if_else() {
        let program = assemble(|label| {
            vec![
                Instruction::JumpFalse {
                    condition: r(5),
                    target: label(3),
                },
                Instruction::Mov { dst: l(0), src: r(6) },
                Instruction::Jump { target: label(4) },
                Instruction::Mov { dst: l(0), src: r(7) },
                add(r(5), l(0), l(1)),
                Instruction::Return { value: r(5) },
            ]
        });
        let analysis = Analysis::new(&program);
        assert_eq!(analysis.live_in(0), [r(5), r(6), r(7), l(1)]);
        assert_eq!(analysis.live_out(0), [r(6), r(7), l(1)]);
        assert_eq!(analysis.live_in(1), [r(6), l(1)]);
        assert_eq!(analysis.live_out(2), [l(0), l(1)]);
        assert_eq!(analysis.live_in(3), [r(7), l(1)]);
        assert_eq!(analysis.live_in(4), [l(0), l(1)]);
        assert_eq!(analysis.live_out(4), [r(5)]);
    }

    #[test]
    fn liveness_propagates_through_unreachable_blocks() {
        let program = assemble(|label| {
            vec![
                Instruction::Jump { target: label(4) },
                Instruction::Jump { target: label(2) },
                Instruction::Jump { target: label(3) },
                Instruction::Return { value: r(5) },
                Instruction::Return { value: r(6) },
            ]
        });
        let analysis = Analysis::new(&program);
        assert_eq!(analysis.live_in(0), [r(6)]);
        assert_eq!(analysis.live_in(1), [r(5)]);
        assert_eq!(analysis.live_out(1), [r(5)]);
        assert_eq!(analysis.live_in(2), [r(5)]);
        assert_eq!(analysis.live_in(3), [r(5)]);
        assert_eq!(analysis.live_in(4), [r(6)]);
    }

    #[test]
    fn loop_carried_values_stay_live_around_the_back_edge() {
        let program = assemble(|label| {
            vec![
                Instruction::Mov { dst: r(5), src: c(0) },
                Instruction::Mov { dst: l(0), src: c(0) },
                jump_less_than(r(5), a(0), label(3), label(7)),
                add(r(6), l(0), r(5)),
                Instruction::Mov { dst: l(0), src: r(6) },
                increment(r(5)),
                Instruction::Jump { target: label(2) },
                Instruction::Return { value: l(0) },
            ]
        });
        let analysis = Analysis::new(&program);
        assert_eq!(analysis.live_in(0), [a(0)]);
        // At the loop header, the counter, the sum and the bound are live.
        assert_eq!(analysis.live_in(2), [r(5), l(0), a(0)]);
        assert_eq!(analysis.live_out(2), [r(5), l(0), a(0)]);
        // The temporary r6 only lives between its definition and use.
        assert_eq!(analysis.live_out(3), [r(5), r(6), a(0)]);
        assert_eq!(analysis.live_in(5), [r(5), l(0), a(0)]);
        assert_eq!(analysis.live_out(6), [r(5), l(0), a(0)]);
        assert_eq!(analysis.live_in(7), [l(0)]);
    }

    #[test]
    fn values_used_by_a_catch_handler_are_live_throughout_the_try_block() {
        let program = assemble_with_handlers(
            |_| {
                vec![
                    Instruction::Mov { dst: r(5), src: c(0) },
                    Instruction::Mov { dst: r(6), src: a(0) },
                    Instruction::Mov { dst: r(5), src: c(1) },
                    Instruction::Throw { src: r(6) },
                    Instruction::Catch {
                        value_feedback: 0,
                        dst: r(7),
                    },
                    add(r(7), r(7), r(5)),
                    Instruction::Return { value: r(7) },
                ]
            },
            &[(1, 4, 4)],
        );
        let analysis = Analysis::new(&program);
        // r5 is live into the handler, so its first value must survive until
        // the second write, and the second until the throw.
        assert_eq!(analysis.live_in(1), [r(5), a(0)]);
        assert_eq!(analysis.live_out(1), [r(5), r(6)]);
        assert_eq!(analysis.live_in(2), [r(5), r(6)]);
        assert_eq!(analysis.live_out(2), [r(5), r(6)]);
        assert_eq!(analysis.live_out(3), [r(5)]);
        assert_eq!(analysis.live_in(4), [r(5)]);
        assert_eq!(analysis.live_in(5), [r(5), r(7)]);
    }

    #[test]
    fn inout_operands_are_both_used_and_defined() {
        let program = assemble_without_labels(vec![increment(r(5)), Instruction::Return { value: r(5) }]);
        let analysis = Analysis::new(&program);
        assert_eq!(analysis.live_in(0), [r(5)]);
        assert_eq!(analysis.live_out(0), [r(5)]);
    }
}
