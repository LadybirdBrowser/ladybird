/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Peephole optimizations of finalized AArch64 instructions.

use super::{LogicalOperation, Opcode};
use crate::target::description::{IntegerWidth, ShiftOperation};
use crate::target::ir::{MachineInstruction, MachineOpcode, MachineOperand};
use crate::target::registers::aarch64::{SP, XZR};

fn is_and64_immediate(instruction: &MachineInstruction) -> bool {
    matches!(
        instruction.opcode.aarch64(),
        Opcode::And64Immediate
            | Opcode::LogicalImmediate {
                operation: LogicalOperation::And,
                width: IntegerWidth::U64,
            }
    )
}

/// Extracts bits with one instruction where a mask and a shift to the right did so.
pub(crate) fn fuse_bitfield_extracts(instructions: &mut Vec<MachineInstruction>) {
    let mut write = 0;
    for read in 0..instructions.len() {
        if write > 0
            && let Some(extract) = bitfield_extract(&instructions[write - 1], &instructions[read])
        {
            instructions[read] = extract;
            write -= 1;
        }
        instructions.swap(write, read);
        write += 1;
    }
    instructions.truncate(write);
}

fn bitfield_extract(and: &MachineInstruction, shift: &MachineInstruction) -> Option<MachineInstruction> {
    let is_shift = shift.opcode.aarch64()
        == Opcode::ShiftImmediate {
            operation: ShiftOperation::RightLogical,
            width: IntegerWidth::U64,
        };
    if !is_and64_immediate(and) || !is_shift {
        return None;
    }
    let (
        [
            MachineOperand::PhysicalRegister(masked),
            source,
            MachineOperand::Immediate(mask),
        ],
        [
            MachineOperand::PhysicalRegister(destination),
            MachineOperand::PhysicalRegister(shifted),
            MachineOperand::Immediate(count),
        ],
    ) = (and.operands.as_slice(), shift.operands.as_slice())
    else {
        return None;
    };
    let mask_bits = i64::from((*mask as u64).trailing_ones());
    let is_low_mask = mask_bits + i64::from((*mask as u64).leading_zeros()) == i64::from(u64::BITS);
    // NB: The masked value is gone after this only if the shift overwrites it.
    (is_low_mask && masked == shifted && masked == destination && (0..mask_bits).contains(count)).then(|| {
        MachineInstruction {
            opcode: MachineOpcode::Aarch64(Opcode::UnsignedBitfieldExtract64),
            operands: vec![
                MachineOperand::PhysicalRegister(*destination),
                source.clone(),
                MachineOperand::Immediate(*count),
                MachineOperand::Immediate(mask_bits - count),
            ],
        }
    })
}

/// Removes copies into the register that the next instruction updates.
///
/// Selected operations update their first operand in place, so the allocator copies an input that stays live. AArch64
/// instructions name their destination apart from their inputs, and can read the original instead.
pub(crate) fn fold_copies_into_updates(instructions: &mut Vec<MachineInstruction>) {
    let mut write = 0;
    for read in 0..instructions.len() {
        if write > 0
            && let Some(source) = updated_copy_source(&instructions[write - 1], &instructions[read])
        {
            instructions[read].operands[1] = source;
            write -= 1;
        }
        instructions.swap(write, read);
        write += 1;
    }
    instructions.truncate(write);
}

/// The source of `copy`, if `update` overwrites the copy and only reads it as its first input.
fn updated_copy_source(copy: &MachineInstruction, update: &MachineInstruction) -> Option<MachineOperand> {
    let Opcode::MoveRegister(copy_width) = copy.opcode.aarch64() else {
        return None;
    };
    let update_width = match update.opcode.aarch64() {
        Opcode::LogicalImmediate { width, .. }
        | Opcode::LogicalRegister { width, .. }
        | Opcode::ShiftImmediate { width, .. }
        | Opcode::ShiftRegister { width, .. } => width,
        Opcode::And64Immediate
        | Opcode::AddSubtractImmediate { .. }
        | Opcode::AddSubtractRegister { .. }
        | Opcode::AddShiftedRegister { .. }
        | Opcode::Multiply64 => IntegerWidth::U64,
        _ => return None,
    };
    // NB: A 32-bit copy clears the upper half, which a 64-bit update would read.
    if copy_width != IntegerWidth::U64 && update_width == IntegerWidth::U64 {
        return None;
    }
    let [
        MachineOperand::PhysicalRegister(copied),
        MachineOperand::PhysicalRegister(source),
    ] = copy.operands.as_slice()
    else {
        return None;
    };
    // NB: These share an encoding, and which of them it means depends on the instruction.
    if [SP, XZR].contains(source) {
        return None;
    }
    let [
        MachineOperand::PhysicalRegister(destination),
        MachineOperand::PhysicalRegister(input),
        others @ ..,
    ] = update.operands.as_slice()
    else {
        return None;
    };
    let reads_copy_again = others
        .iter()
        .any(|operand| matches!(operand, MachineOperand::PhysicalRegister(register) if register == copied));
    (destination == copied && input == copied && !reads_copy_again).then_some(MachineOperand::PhysicalRegister(*source))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::target::registers::PhysicalRegister;
    use crate::target::registers::aarch64::{X0, X1, X2};

    fn instruction(opcode: Opcode, operands: Vec<MachineOperand>) -> MachineInstruction {
        MachineInstruction {
            opcode: MachineOpcode::Aarch64(opcode),
            operands,
        }
    }

    fn register(register: PhysicalRegister) -> MachineOperand {
        MachineOperand::PhysicalRegister(register)
    }

    fn copy(width: IntegerWidth, destination: PhysicalRegister, source: PhysicalRegister) -> MachineInstruction {
        instruction(
            Opcode::MoveRegister(width),
            vec![register(destination), register(source)],
        )
    }

    fn multiply(destination: PhysicalRegister, lhs: PhysicalRegister, rhs: PhysicalRegister) -> MachineInstruction {
        instruction(
            Opcode::Multiply64,
            vec![register(destination), register(lhs), register(rhs)],
        )
    }

    #[track_caller]
    fn assert_unchanged(pass: fn(&mut Vec<MachineInstruction>), instructions: Vec<MachineInstruction>) {
        let mut rewritten = instructions.clone();
        pass(&mut rewritten);
        assert_eq!(format!("{rewritten:?}"), format!("{instructions:?}"));
    }

    #[test]
    fn updates_read_the_original_of_a_copy() {
        let mut instructions = vec![copy(IntegerWidth::U64, X0, X1), multiply(X0, X0, X2)];
        fold_copies_into_updates(&mut instructions);
        assert_eq!(instructions.len(), 1);
        assert_eq!(instructions[0].operands, [register(X0), register(X1), register(X2)]);
    }

    #[test]
    fn preserves_copies_that_are_needed() {
        // The copy stays live after an instruction that does not overwrite it.
        assert_unchanged(
            fold_copies_into_updates,
            vec![copy(IntegerWidth::U64, X0, X1), multiply(X2, X0, X2)],
        );
        // The copy is also the other input.
        assert_unchanged(
            fold_copies_into_updates,
            vec![copy(IntegerWidth::U64, X0, X1), multiply(X0, X0, X0)],
        );
        // The copy clears the upper half of the value.
        assert_unchanged(
            fold_copies_into_updates,
            vec![copy(IntegerWidth::U32, X0, X1), multiply(X0, X0, X2)],
        );
        // The stack pointer and the zero register share an encoding.
        assert_unchanged(
            fold_copies_into_updates,
            vec![copy(IntegerWidth::U64, X0, SP), multiply(X0, X0, X2)],
        );
    }

    fn mask_and_shift(mask: i64, count: i64, destination: PhysicalRegister) -> Vec<MachineInstruction> {
        vec![
            instruction(
                Opcode::And64Immediate,
                vec![register(X0), register(X1), MachineOperand::Immediate(mask)],
            ),
            instruction(
                Opcode::ShiftImmediate {
                    operation: ShiftOperation::RightLogical,
                    width: IntegerWidth::U64,
                },
                vec![register(destination), register(X0), MachineOperand::Immediate(count)],
            ),
        ]
    }

    #[test]
    fn extracts_bitfields_with_one_instruction() {
        let mut instructions = mask_and_shift((1 << 40) - 1, 9, X0);
        fuse_bitfield_extracts(&mut instructions);
        assert_eq!(instructions.len(), 1);
        assert_eq!(instructions[0].opcode.aarch64(), Opcode::UnsignedBitfieldExtract64);
        assert_eq!(
            instructions[0].operands,
            [
                register(X0),
                register(X1),
                MachineOperand::Immediate(9),
                MachineOperand::Immediate(31)
            ]
        );
    }

    #[test]
    fn preserves_masks_that_are_no_bitfield() {
        // The masked value stays live.
        assert_unchanged(fuse_bitfield_extracts, mask_and_shift((1 << 40) - 1, 9, X2));
        // The mask has other than low bits.
        assert_unchanged(fuse_bitfield_extracts, mask_and_shift(0xff00, 9, X0));
        // Nothing of the masked value is left.
        assert_unchanged(fuse_bitfield_extracts, mask_and_shift(0xff, 8, X0));
    }
}
