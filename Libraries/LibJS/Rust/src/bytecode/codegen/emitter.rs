/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the emission core writes instructions with, and what it leaves when it is done.

use super::ConstantTable;
use crate::bytecode::executable_data::{ExceptionHandler, StrictRange};
use crate::bytecode::operand::IdentifierTableIndex;
use crate::bytecode::operand::Operand;
use crate::bytecode::operand::OperandType;
use crate::layout::buffer::BlockSlice;
use crate::u32_from_usize;

/// The result of assembling bytecode.
pub struct AssembledBytecode {
    pub bytecode: BlockSlice<u8>,
    pub strict_ranges: Box<[StrictRange]>,
    pub source_map: BlockSlice<u8>,
    /// See `ExecutableData::binding_names()`.
    pub binding_names: Box<[IdentifierTableIndex]>,
    pub exception_handlers: Box<[ExceptionHandler]>,
    pub number_of_registers: u32,
    /// One past the highest `Operand::argument` index referenced by any
    /// instruction, or 0 if the bytecode never reads an argument.
    pub number_of_arguments: u32,
    /// Whether the only instructions that refer to the rest parameter are the CreateRestParams that makes it and
    /// CallWithRestArguments instructions.
    pub rest_parameter_is_only_forwarded: bool,
}

/// The first frame slot that an operand cannot name, which is what an operand that is left out holds.
pub(crate) const FIRST_WIDE_SLOT: u32 = 255;

/// Where an operand that is not a low register sits in a block, and what kind of operand it is.
#[derive(Clone, Copy)]
pub(super) struct OperandPosition {
    pub(super) offset: u32,
    pub(super) operand: Operand,
}

/// What the generated encoder writes an instruction with: the bytes of its block, and the notes for `finish()`.
pub struct BlockEncoder<'a> {
    pub bytes: &'a mut Vec<u8>,
    pub(crate) constants: &'a ConstantTable,
    /// An instruction with an already bound target uses its loop variant, if it has one.
    pub(crate) is_back_edge: bool,
    operand_positions: &'a mut Vec<OperandPosition>,
    label_positions: &'a mut Vec<u32>,
    /// One past the highest argument that an instruction refers to so far.
    number_of_arguments: &'a mut u32,
    /// The register to note the position of the first time it comes up.
    watched: Operand,
    pub(super) watched_position: u32,
}

impl<'a> BlockEncoder<'a> {
    #[inline(always)]
    pub(super) fn for_stream(
        bytes: &'a mut Vec<u8>,
        constants: &'a ConstantTable,
        operand_positions: &'a mut Vec<OperandPosition>,
        label_positions: &'a mut Vec<u32>,
        number_of_arguments: &'a mut u32,
        watched: Operand,
        is_back_edge: bool,
    ) -> Self {
        Self {
            bytes,
            constants,
            operand_positions,
            label_positions,
            number_of_arguments,
            is_back_edge,
            watched,
            watched_position: u32::MAX,
        }
    }
}

impl BlockEncoder<'_> {
    /// An operand of the instruction about to be written, `offset` bytes into it. Only registers have their place in
    /// the frame at this point: the others come after the registers, whose number is not known yet.
    #[inline(always)]
    pub fn operand(&mut self, operand: Operand, offset: usize) -> u32 {
        match operand.operand_type() {
            OperandType::Register => {
                if operand == self.watched {
                    self.watched = Operand::invalid();
                    self.watched_position = u32_from_usize(self.bytes.len() + offset);
                }
                if operand.index() >= FIRST_WIDE_SLOT {
                    self.note_operand(offset, operand);
                }
            }
            OperandType::Argument => {
                *self.number_of_arguments = (*self.number_of_arguments).max(operand.index() + 1);
                self.note_operand(offset, operand);
            }
            OperandType::Local | OperandType::Constant => self.note_operand(offset, operand),
        }
        operand.raw()
    }

    #[inline(always)]
    fn note_operand(&mut self, offset: usize, operand: Operand) {
        self.operand_positions.push(OperandPosition {
            offset: u32_from_usize(self.bytes.len() + offset),
            operand,
        });
    }

    /// Notes that the instruction about to be written has a label `offset` bytes in.
    #[inline(always)]
    pub fn note_label(&mut self, offset: usize) {
        self.label_positions.push(u32_from_usize(self.bytes.len() + offset));
    }
}

/// Where the parts of a frame start: `[registers | locals | constants | arguments]`.
#[derive(Clone, Copy)]
pub(super) struct FrameLayout {
    pub(super) register_count: u32,
    pub(super) local_count: u32,
    pub(super) constant_count: u32,
}

impl FrameLayout {
    #[inline(always)]
    pub(super) fn start_of(self, operand_type: OperandType) -> u32 {
        match operand_type {
            OperandType::Register => 0,
            OperandType::Local => self.register_count,
            OperandType::Constant => self.register_count + self.local_count,
            OperandType::Argument => self.register_count + self.local_count + self.constant_count,
        }
    }

    /// The frame slot after unused constants have been removed and the remaining constants put in order.
    pub(super) fn slot_of(self, operand: Operand, new_constant_indices: &[u32]) -> u32 {
        let operand_type = operand.operand_type();
        let index = operand.index();
        self.start_of(operand_type)
            + match operand_type {
                OperandType::Constant => new_constant_indices[index as usize],
                _ => index,
            }
    }
}
