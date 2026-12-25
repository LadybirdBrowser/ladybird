/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Peephole optimizations of finalized AArch64 instructions.

use super::Opcode;
use crate::target::description::IntegerWidth;
use crate::target::ir::{MachineInstruction, MachineOperand};
use crate::target::registers::aarch64::{SP, XZR};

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
    use crate::target::ir::MachineOpcode;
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
}
