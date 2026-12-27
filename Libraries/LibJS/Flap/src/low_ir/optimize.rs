/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Machine-level optimizations before register allocation.

use super::{
    AddressDisplacement, AddressRegister, AddressScale, ControlFlowOpcode, ControlFlowOperand, Instruction, Label,
    MemoryAddress, Operand, VirtualRegister,
};
use crate::hash::{HashMap, HashSet};
use crate::intrinsic::{
    BranchOperation, ComparisonRelation, EqualityCondition, FloatConversion, FloatingPointOperation,
    IntegerBinaryOperation, IntegerSignedness, MemoryOperation, ShiftOperation,
};
use crate::target::description::ZeroCondition;
use crate::target::description::{
    BinaryOperation, IntegerWidth, MemoryWidth, OperandKind, Operation, PairWidth, SignCondition,
};
use crate::types::InterpreterRegister;

/// Invert a conditional branch when its taken block follows an unconditional
/// jump. This removes the jump while preserving block order.
pub(crate) fn invert_branches_over_jumps<O: ControlFlowOperand, C: ControlFlowOpcode>(
    instructions: &mut Vec<Instruction<O, C>>,
) {
    let (mut read, mut write) = (0, 0);
    while read < instructions.len() {
        let inverted = (read + 2 < instructions.len())
            .then(|| inverted_branch(instructions, read))
            .flatten();
        if write != read {
            instructions.swap(write, read);
        }
        let Some((operation, jump_target)) = inverted else {
            read += 1;
            write += 1;
            continue;
        };
        instructions[write].opcode = instructions[write].opcode.replacing_operation(operation);
        *instructions[write]
            .operands
            .last_mut()
            .expect("a branch names its target") = O::from_label(jump_target);
        read += 2;
        write += 1;
    }
    instructions.truncate(write);
}

fn inverted_branch<O: ControlFlowOperand, C: ControlFlowOpcode>(
    instructions: &[Instruction<O, C>],
    index: usize,
) -> Option<(Operation, Label)> {
    let operation = inverted_branch_operation(&instructions[index].opcode)?;
    let branch_target = instructions[index].operands.last().and_then(O::label)?;
    let [jump_target] = &instructions[index + 1].operands[..] else {
        return None;
    };
    let jump_target = jump_target.label()?;
    let [fallthrough_label] = &instructions[index + 2].operands[..] else {
        return None;
    };
    let fallthrough_label = fallthrough_label.label()?;
    if instructions[index + 1].opcode.operation() != Operation::Control(crate::intrinsic::ControlOperation::JumpLabel)
        || instructions[index + 2].opcode.operation() != Operation::Label
        || branch_target != fallthrough_label
    {
        return None;
    }
    Some((operation, jump_target.clone()))
}

pub(crate) fn inverted_branch_operation(opcode: &impl ControlFlowOpcode) -> Option<Operation> {
    let operation = opcode.operation();
    Some(match operation {
        Operation::Branch(operation) => Operation::Branch(operation.inverted()?),
        Operation::Or32Branch(condition) => Operation::Or32Branch(condition.inverted()),
        Operation::AllBitsBranch { width, condition } => Operation::AllBitsBranch {
            width,
            condition: condition.inverted(),
        },
        _ => return None,
    })
}

pub(crate) fn remove_unreferenced_labels<O: ControlFlowOperand, C: ControlFlowOpcode>(
    instructions: &mut Vec<Instruction<O, C>>,
) {
    let keep = {
        let referenced = instructions
            .iter()
            .filter(|instruction| instruction.opcode.operation() != Operation::Label)
            .flat_map(|instruction| &instruction.operands)
            .filter_map(ControlFlowOperand::label)
            .collect::<HashSet<_>>();
        instructions
            .iter()
            .map(|instruction| {
                instruction.opcode.operation() != Operation::Label
                    || matches!(instruction.operands.as_slice(), [operand] if operand.label().is_some_and(|label| referenced.contains(label)))
            })
            .collect::<Vec<_>>()
    };
    let mut index = 0;
    instructions.retain(|_| {
        index += 1;
        keep[index - 1]
    });
}

/// How many operands of a listing name each virtual register.
///
/// A peephole rewrite that folds a value away has to know the value is named
/// nowhere else. Counting that per window means scanning the whole listing per
/// instruction, which on a large function is thousands of scans of thousands
/// of instructions.
#[derive(Default)]
struct OperandReferences(HashMap<VirtualRegister, usize>);

impl OperandReferences {
    fn count(instructions: &[Instruction]) -> Self {
        let mut counts: HashMap<VirtualRegister, usize> = HashMap::default();
        for instruction in instructions {
            for operand in &instruction.operands {
                match operand {
                    Operand::VirtualRegister(register) => *counts.entry(register.clone()).or_default() += 1,
                    // An address naming the same register as both base and
                    // index is still one operand that references it.
                    Operand::Address(address) => {
                        let mut counted = None;
                        for candidate in std::iter::once(&address.base).chain(&address.index) {
                            let AddressRegister::Virtual(register) = candidate else {
                                continue;
                            };
                            if counted == Some(register) {
                                continue;
                            }
                            counted = Some(register);
                            *counts.entry(register.clone()).or_default() += 1;
                        }
                    }
                    _ => {}
                }
            }
        }
        Self(counts)
    }

    fn get(&self, register: &VirtualRegister) -> usize {
        self.0.get(register).copied().unwrap_or_default()
    }
}

fn rewrite_windows(
    instructions: &mut Vec<Instruction>,
    width: usize,
    mut rewrite: impl FnMut(&[Instruction]) -> Option<Instruction>,
) {
    let (mut read, mut write) = (0, 0);
    while read < instructions.len() {
        if read + width <= instructions.len()
            && let Some(replacement) = rewrite(&instructions[read..read + width])
        {
            instructions[write] = replacement;
            read += width;
            write += 1;
            continue;
        }
        if write != read {
            instructions.swap(write, read);
        }
        read += 1;
        write += 1;
    }
    instructions.truncate(write);
}

pub(crate) fn eliminate_duplicate_nonzero_assertions(instructions: &mut Vec<Instruction>) {
    rewrite_windows(instructions, 2, |window| {
        let [first, second] = window else { return None };
        let [value] = first.operands.as_slice() else {
            return None;
        };
        if first.opcode != Operation::AssertNonzero {
            return None;
        }
        let duplicate = match second.opcode {
            Operation::AssertNonzero => second.operands.as_slice() == [value.clone()],
            Operation::AssertBranch(BranchOperation::Zero {
                width: IntegerWidth::U64,
                condition: ZeroCondition::Zero,
            }) => second.operands.first() == Some(value),
            _ => false,
        };
        duplicate.then(|| first.clone())
    });
}

/// Asserts that a compressed cell pointer is not null before it is decompressed, so that decompressing it does not have
/// to keep null.
pub(crate) fn assert_nonnull_before_decompression(instructions: &mut [Instruction]) {
    for index in 1..instructions.len() {
        let [decompression, assertion] = &mut instructions[index - 1..=index] else {
            unreachable!()
        };
        // NB: The compressed pointer is zero exactly if the cell pointer is, and both are in the register that the
        //     assertion tests.
        if decompression.opcode.operation() == (Operation::DecompressCellPointer { nullable: true })
            && decompression.operands[0] == decompression.operands[1]
            && assertion.operands.first() == decompression.operands.first()
            && matches!(
                assertion.opcode.operation(),
                Operation::AssertNonzero
                    | Operation::AssertBranch(BranchOperation::Zero {
                        width: IntegerWidth::U64,
                        condition: ZeroCondition::Zero,
                    })
            )
        {
            decompression.opcode = Operation::DecompressCellPointer { nullable: false };
            instructions.swap(index - 1, index);
        }
    }
}

pub(crate) fn propagate_single_assignment_copies(instructions: &mut Vec<Instruction>) {
    let mut definition_counts = HashMap::default();
    let mut pinned = HashSet::default();
    for instruction in instructions.iter() {
        let info = instruction.opcode.description();
        for (index, _) in info.x86_64.fixed_operands.iter().chain(info.aarch64.fixed_operands) {
            if let Some(Operand::VirtualRegister(register)) = instruction.operands.get(*index) {
                pinned.insert(register.clone());
            }
        }
        for (index, operand) in instruction.operands.iter().enumerate() {
            let kind = info.operand_kind(index, instruction.operands.len());
            if !matches!(
                kind,
                Some(
                    OperandKind::GprOut
                        | OperandKind::GprInOut
                        | OperandKind::FprOut
                        | OperandKind::FprInOut
                        | OperandKind::RegisterOut
                )
            ) {
                continue;
            }
            if let Operand::VirtualRegister(register) = operand {
                *definition_counts.entry(register.clone()).or_default() += 1;
            }
        }
    }
    let replacements = instructions
        .iter()
        .filter_map(|instruction| {
            let [Operand::VirtualRegister(destination), Operand::VirtualRegister(source)] =
                instruction.operands.as_slice()
            else {
                return None;
            };
            let same_class_float_copy =
                instruction.opcode.operation() == Operation::FloatMove && destination.class() == source.class();
            ((instruction.opcode.operation() == Operation::Move(IntegerWidth::U64) || same_class_float_copy)
                && destination.is_ssa()
                && !destination.is_edge_temporary()
                && source.is_ssa()
                && !pinned.contains(destination)
                && !pinned.contains(source)
                && definition_counts.get(destination) == Some(&1))
            .then(|| (destination.clone(), source.clone()))
        })
        .collect::<HashMap<_, _>>();
    if replacements.is_empty() {
        return;
    }
    let resolve = |register: &super::VirtualRegister| {
        let mut resolved = register;
        while let Some(replacement) = replacements.get(resolved) {
            resolved = replacement;
        }
        resolved.clone()
    };
    for instruction in instructions.iter_mut() {
        for operand in &mut instruction.operands {
            match operand {
                Operand::VirtualRegister(register) => *register = resolve(register),
                Operand::Address(address) => {
                    for register in [&mut address.base].into_iter().chain(address.index.iter_mut()) {
                        if let AddressRegister::Virtual(register) = register {
                            *register = resolve(register);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    instructions.retain(|instruction| {
        !matches!(
            instruction.operands.as_slice(),
            [Operand::VirtualRegister(destination), Operand::VirtualRegister(source)]
                if matches!(
                    instruction.opcode.operation(),
                    Operation::Move(IntegerWidth::U64) | Operation::FloatMove
                ) && destination == source
        )
    });
}

/// Use the pinned VM register for address-only copies. Other instructions may write the
/// copy or require a specific register.
pub(crate) fn use_pinned_vm_in_addresses(
    instructions: &mut Vec<Instruction>,
    vm: crate::target::registers::PhysicalRegister,
) {
    fn vm_load(instruction: &Instruction) -> Option<&VirtualRegister> {
        match instruction.operands.as_slice() {
            [Operand::VirtualRegister(register)] if instruction.opcode.operation() == Operation::LoadVm => {
                Some(register)
            }
            _ => None,
        }
    }
    let mut copies = instructions.iter().filter_map(vm_load).cloned().collect::<HashSet<_>>();
    if copies.is_empty() {
        return;
    }
    for instruction in instructions.iter() {
        if instruction.opcode.operation() == Operation::LoadVm {
            continue;
        }
        for operand in &instruction.operands {
            if let Operand::VirtualRegister(register) = operand {
                copies.remove(register);
            }
        }
    }
    instructions.retain_mut(|instruction| {
        if let Some(register) = vm_load(instruction) {
            return !copies.contains(register);
        }
        for operand in &mut instruction.operands {
            let Operand::Address(address) = operand else { continue };
            for register in std::iter::once(&mut address.base).chain(&mut address.index) {
                if let AddressRegister::Virtual(name) = register
                    && copies.contains(name)
                {
                    *register = AddressRegister::Physical(vm);
                }
            }
        }
        true
    });
}

pub(crate) fn select_copy_add_immediates(instructions: &mut Vec<Instruction>) {
    rewrite_windows(instructions, 2, |window| {
        let [copy, add] = window else { unreachable!() };
        let (
            [Operand::VirtualRegister(destination), Operand::VirtualRegister(source)],
            [Operand::VirtualRegister(add_destination), Operand::Immediate(immediate)],
        ) = (copy.operands.as_slice(), add.operands.as_slice())
        else {
            return None;
        };
        if copy.opcode.operation() != Operation::Move(IntegerWidth::U64)
            || add.opcode.operation()
                != (Operation::IntegerBinary {
                    operation: IntegerBinaryOperation::Binary(BinaryOperation::Add),
                    width: IntegerWidth::U64,
                })
            || destination != add_destination
            || destination == source
        {
            return None;
        }
        Some(Instruction {
            opcode: Operation::LoadEffectiveAddress,
            operands: vec![
                Operand::VirtualRegister(destination.clone()),
                Operand::Address(MemoryAddress {
                    base: AddressRegister::Virtual(source.clone()),
                    index: None,
                    scale: None,
                    displacement: Some(AddressDisplacement::Immediate(*immediate)),
                }),
            ],
        })
    });
}

pub(crate) fn fuse_or32_sign_branches(instructions: &mut Vec<Instruction>) {
    rewrite_windows(instructions, 2, |window| {
        let [operation, branch] = window else { unreachable!() };
        let [destination, lhs, rhs] = operation.operands.as_slice() else {
            return None;
        };
        let [Operand::VirtualRegister(branch_value), label] = branch.operands.as_slice() else {
            return None;
        };
        let Operand::VirtualRegister(destination_register) = destination else {
            return None;
        };
        let opcode = match branch.opcode.operation() {
            Operation::Branch(BranchOperation::Sign {
                width: IntegerWidth::U32,
                condition: SignCondition::Negative,
            }) => Operation::Or32Branch(SignCondition::Negative),
            Operation::Branch(BranchOperation::Sign {
                width: IntegerWidth::U32,
                condition: SignCondition::NotNegative,
            }) => Operation::Or32Branch(SignCondition::NotNegative),
            _ => return None,
        };
        if operation.opcode.operation()
            != (Operation::IntegerBinary {
                operation: IntegerBinaryOperation::Binary(BinaryOperation::Or),
                width: IntegerWidth::U32,
            })
            || destination_register != branch_value
        {
            return None;
        }
        Some(Instruction {
            opcode,
            operands: vec![destination.clone(), lhs.clone(), rhs.clone(), label.clone()],
        })
    });
}

pub(crate) fn fuse_adjacent_sequence_stores(instructions: &mut Vec<Instruction>) {
    let adjacent_indices = instructions
        .iter()
        .filter_map(|instruction| {
            let [Operand::VirtualRegister(destination), Operand::Address(address)] = instruction.operands.as_slice()
            else {
                return None;
            };
            let AddressRegister::Virtual(base) = &address.base else {
                return None;
            };
            (instruction.opcode.operation() == Operation::LoadEffectiveAddress
                && address.index.is_none()
                && address.scale.is_none()
                && address.displacement == Some(AddressDisplacement::Immediate(1)))
            .then(|| (destination.clone(), base.clone()))
        })
        .collect::<HashMap<_, _>>();
    rewrite_windows(instructions, 2, |window| {
        let [first, second] = window else { unreachable!() };
        let ([Operand::Address(first_address), first_value], [Operand::Address(second_address), second_value]) =
            (first.operands.as_slice(), second.operands.as_slice())
        else {
            return None;
        };
        let (first_index, first_scale) = virtual_scaled_index(first_address)?;
        let (second_index, second_scale) = virtual_scaled_index(second_address)?;
        if first.opcode.operation() != Operation::store(MemoryWidth::DoubleWord)
            || second.opcode.operation() != Operation::store(MemoryWidth::DoubleWord)
            || first_address.base != second_address.base
            || first_scale != 8
            || second_scale != first_scale
            || adjacent_indices.get(second_index) != Some(first_index)
        {
            return None;
        }
        Some(Instruction {
            opcode: Operation::StorePairIndexed(PairWidth::DoubleWord),
            operands: vec![
                address_register_operand(&first_address.base),
                Operand::VirtualRegister(first_index.clone()),
                Operand::Immediate(8),
                first_value.clone(),
                second_value.clone(),
            ],
        })
    });
}

/// Stores zero to adjacent fields with one store, where the address of the first one is aligned for that.
pub(crate) fn fuse_adjacent_zero_stores(instructions: &mut Vec<Instruction>) {
    /// The base, offset and width of a store of zero to a field.
    fn zero_store(instruction: &Instruction) -> Option<(&AddressRegister, i64, MemoryWidth)> {
        let [Operand::Address(address), Operand::Immediate(0)] = instruction.operands.as_slice() else {
            return None;
        };
        let Operation::Memory(MemoryOperation::Store(width)) = instruction.opcode.operation() else {
            return None;
        };
        let offset = match address.displacement {
            Some(AddressDisplacement::Immediate(offset)) => offset,
            Some(AddressDisplacement::LayoutConstant(offset)) => offset.value(),
            _ => return None,
        };
        (address.index.is_none() && address.scale.is_none()).then_some((&address.base, offset, width))
    }
    for (width, bytes, fused_width) in [
        (MemoryWidth::Byte, 1, MemoryWidth::HalfWord),
        (MemoryWidth::HalfWord, 2, MemoryWidth::Word),
        (MemoryWidth::Word, 4, MemoryWidth::DoubleWord),
    ] {
        rewrite_windows(instructions, 2, |window| {
            let [first, second] = window else { unreachable!() };
            let (first_base, first_offset, first_width) = zero_store(first)?;
            let (second_base, second_offset, second_width) = zero_store(second)?;
            let adjacent = first_base == second_base
                && [first_width, second_width] == [width; 2]
                && second_offset == first_offset + bytes
                && first_offset % (2 * bytes) == 0;
            adjacent.then(|| Instruction {
                opcode: Operation::store(fused_width),
                operands: first.operands.clone(),
            })
        });
    }
}

pub(crate) fn fuse_indexed_offset_stores(instructions: &mut Vec<Instruction>) {
    let references = OperandReferences::count(instructions);
    rewrite_windows(instructions, 2, |window| {
        let [load_address, store] = window else { unreachable!() };
        let (
            [Operand::VirtualRegister(address), Operand::Address(offset_address)],
            [Operand::Address(store_address), value],
        ) = (load_address.operands.as_slice(), store.operands.as_slice())
        else {
            return None;
        };
        let AddressRegister::Virtual(base) = &offset_address.base else {
            return None;
        };
        let offset = match &offset_address.displacement {
            Some(AddressDisplacement::Immediate(offset)) => Operand::Immediate(*offset),
            Some(AddressDisplacement::LayoutConstant(offset)) => Operand::LayoutConstant(*offset),
            _ => return None,
        };
        let (store_index, scale) = virtual_scaled_index(store_address)?;
        if load_address.opcode.operation() != Operation::LoadEffectiveAddress
            || store.opcode.operation() != Operation::store(MemoryWidth::DoubleWord)
            || store_address.base != AddressRegister::Virtual(address.clone())
            || offset_address.index.is_some()
            || offset_address.scale.is_some()
            || references.get(address) != 2
        {
            return None;
        }
        if !matches!(scale, 1 | 2 | 4 | 8) {
            return None;
        }
        Some(Instruction {
            opcode: Operation::Store64IndexedOffset,
            operands: vec![
                Operand::VirtualRegister(base.clone()),
                Operand::VirtualRegister(store_index.clone()),
                Operand::Immediate(scale),
                offset,
                value.clone(),
            ],
        })
    });
}

pub(crate) fn select_zero_moves(instructions: &mut [Instruction]) {
    for instruction in instructions {
        let [Operand::VirtualRegister(destination), Operand::Immediate(0)] = instruction.operands.as_slice() else {
            continue;
        };
        if instruction.opcode.operation() == Operation::Move(IntegerWidth::U64) {
            instruction.opcode = Operation::IntegerBinary {
                operation: IntegerBinaryOperation::Binary(BinaryOperation::Xor),
                width: IntegerWidth::U64,
            };
            instruction.operands = vec![
                Operand::VirtualRegister(destination.clone()),
                Operand::VirtualRegister(destination.clone()),
            ];
        }
    }
}

pub(crate) fn fuse_scaled_addresses(instructions: &mut Vec<Instruction>) {
    let references = OperandReferences::count(instructions);
    rewrite_windows(instructions, 3, |window| {
        let [multiply, copy, add] = window else { unreachable!() };
        let (
            [
                Operand::VirtualRegister(product),
                Operand::VirtualRegister(scaled_index),
                scale,
            ],
            [Operand::VirtualRegister(destination), Operand::VirtualRegister(base)],
            [
                Operand::VirtualRegister(add_destination),
                Operand::VirtualRegister(addend),
            ],
        ) = (
            multiply.operands.as_slice(),
            copy.operands.as_slice(),
            add.operands.as_slice(),
        )
        else {
            return None;
        };
        let scale = match scale {
            Operand::Immediate(scale) | Operand::ValueConstant(scale) => *scale,
            Operand::LayoutConstant(scale) => scale.value(),
            _ => return None,
        };
        if multiply.opcode.operation()
            != (Operation::IntegerBinary {
                operation: IntegerBinaryOperation::Binary(BinaryOperation::Multiply),
                width: IntegerWidth::U64,
            })
            || copy.opcode.operation() != Operation::Move(IntegerWidth::U64)
            || add.opcode.operation()
                != (Operation::IntegerBinary {
                    operation: IntegerBinaryOperation::Binary(BinaryOperation::Add),
                    width: IntegerWidth::U64,
                })
            || destination != add_destination
            || product != addend
            || !matches!(scale, 1 | 2 | 4 | 8)
            || references.get(product) != 2
        {
            return None;
        }
        Some(Instruction {
            opcode: Operation::LoadEffectiveAddress,
            operands: vec![
                Operand::VirtualRegister(destination.clone()),
                Operand::Address(MemoryAddress {
                    base: AddressRegister::Virtual(base.clone()),
                    index: Some(AddressRegister::Virtual(scaled_index.clone())),
                    scale: Some(AddressScale::Immediate(scale)),
                    displacement: None,
                }),
            ],
        })
    });
}

/// Selects one address computation for a copy that an addition of another register updates.
pub(crate) fn select_register_additions(instructions: &mut Vec<Instruction>) {
    rewrite_windows(instructions, 2, |window| {
        let [copy, add] = window else { unreachable!() };
        let (
            [Operand::VirtualRegister(destination), Operand::VirtualRegister(base)],
            [
                Operand::VirtualRegister(add_destination),
                Operand::VirtualRegister(addend),
            ],
        ) = (copy.operands.as_slice(), add.operands.as_slice())
        else {
            return None;
        };
        let selectable = copy.opcode.operation() == Operation::Move(IntegerWidth::U64)
            && add.opcode.operation()
                == (Operation::IntegerBinary {
                    operation: IntegerBinaryOperation::Binary(BinaryOperation::Add),
                    width: IntegerWidth::U64,
                })
            && destination == add_destination
            && destination != addend
            && destination != base;
        selectable.then(|| Instruction {
            opcode: Operation::LoadEffectiveAddress,
            operands: vec![
                Operand::VirtualRegister(destination.clone()),
                Operand::Address(MemoryAddress {
                    base: AddressRegister::Virtual(base.clone()),
                    index: Some(AddressRegister::Virtual(addend.clone())),
                    scale: None,
                    displacement: None,
                }),
            ],
        })
    });
}

/// Lets loads and stores compute the addresses they access, where an instruction of its own did so only for them.
pub(crate) fn fold_effective_addresses(instructions: &mut Vec<Instruction>) {
    let references = OperandReferences::count(instructions);
    let mut folded = vec![false; instructions.len()];
    for index in 0..instructions.len() {
        if instructions[index].opcode.operation() != Operation::LoadEffectiveAddress {
            continue;
        }
        let [Operand::VirtualRegister(destination), Operand::Address(address)] =
            instructions[index].operands.as_slice()
        else {
            continue;
        };
        if !destination.is_ssa() {
            continue;
        }
        let uses = references.get(destination) - 1;
        let Some(accesses) = foldable_accesses(&instructions[index + 1..], destination, address, uses) else {
            continue;
        };
        for (offset, address) in accesses {
            *instructions[index + 1 + offset]
                .operands
                .iter_mut()
                .find(|operand| matches!(operand, Operand::Address(_)))
                .expect("the access has an address") = Operand::Address(address);
        }
        folded[index] = true;
    }
    let mut index = 0;
    instructions.retain(|_| {
        index += 1;
        !folded[index - 1]
    });
}

/// The accesses among `instructions` that use the address in `destination`, with that address folded into theirs, if
/// these are all its `uses`, and the registers it is computed from still have their values there.
fn foldable_accesses(
    instructions: &[Instruction],
    destination: &VirtualRegister,
    address: &MemoryAddress,
    uses: usize,
) -> Option<Vec<(usize, MemoryAddress)>> {
    let mut accesses = Vec::new();
    for (index, instruction) in instructions.iter().enumerate() {
        if accesses.len() == uses {
            break;
        }
        let operation = instruction.opcode.operation();
        // NB: Only straight code is certain to run after the address is computed. A call would also have to preserve
        //     more registers.
        if matches!(operation, Operation::Label | Operation::Call(_)) {
            return None;
        }
        for operand in &instruction.operands {
            match operand {
                Operand::Address(accessed) => {
                    let base = AddressRegister::Virtual(destination.clone());
                    if accessed.index.as_ref() == Some(&base) {
                        return None;
                    }
                    if accessed.base != base {
                        continue;
                    }
                    let (Operation::Memory(MemoryOperation::Load { width, .. })
                    | Operation::Memory(MemoryOperation::Store(width))) = operation
                    else {
                        return None;
                    };
                    accesses.push((index, combined_address(address, accessed, width)?));
                }
                Operand::VirtualRegister(register) if register == destination => return None,
                _ => {}
            }
        }
        let overwrites_input = instruction.operands.iter().enumerate().any(|(operand_index, operand)| {
            let register = match operand {
                Operand::VirtualRegister(register) => AddressRegister::Virtual(register.clone()),
                Operand::InterpreterRegister(register) => AddressRegister::Interpreter(*register),
                _ => return false,
            };
            let kind = instruction
                .opcode
                .description()
                .operand_kind(operand_index, instruction.operands.len());
            (address.base == register || address.index.as_ref() == Some(&register)) && !is_input(kind)
        });
        if overwrites_input && accesses.len() < uses {
            return None;
        }
    }
    (uses > 0 && accesses.len() == uses).then_some(accesses)
}

/// The address `accessed`, whose base is `address`, if both backends can encode it for an access of `width`.
fn combined_address(address: &MemoryAddress, accessed: &MemoryAddress, width: MemoryWidth) -> Option<MemoryAddress> {
    let displacement = |address: &MemoryAddress| match address.displacement {
        None => Some(0),
        Some(AddressDisplacement::Immediate(displacement)) => Some(displacement),
        Some(AddressDisplacement::LayoutConstant(displacement)) => Some(displacement.value()),
        Some(AddressDisplacement::BytecodeField(_)) => None,
    };
    if accessed.index.is_some() || accessed.scale.is_some() {
        return None;
    }
    let bytes = width.bytes();
    let displacement = displacement(address)?.checked_add(displacement(accessed)?)?;
    let is_encodable = match (&address.index, &address.scale) {
        // NB: The instruction pointer is one register on AArch64.
        (Some(index), None)
            if address.base == AddressRegister::Interpreter(InterpreterRegister::ProgramBase)
                && *index == AddressRegister::Interpreter(InterpreterRegister::ProgramCounter) =>
        {
            (0..=255).contains(&displacement)
        }
        (Some(_), None) => displacement == 0,
        (Some(_), Some(AddressScale::Immediate(scale))) => displacement == 0 && *scale == bytes,
        (None, None) => {
            (0..=255).contains(&displacement)
                || displacement % bytes == 0 && (0..=4095).contains(&(displacement / bytes))
        }
        _ => false,
    };
    is_encodable.then(|| MemoryAddress {
        displacement: (displacement != 0).then_some(AddressDisplacement::Immediate(displacement)),
        ..address.clone()
    })
}

/// Compares a value itself with a mask of its high bits, where a branch depends on whether all of them are set.
///
/// No value below such a mask has all of its bits, and no value from it on lacks one.
pub(crate) fn select_high_mask_comparisons(instructions: &mut Vec<Instruction>) {
    let references = OperandReferences::count(instructions);
    let mut index = 0;
    while index + 4 <= instructions.len() {
        if let Some(comparison) = high_mask_comparison(&instructions[index..index + 4], &references) {
            instructions.splice(index..index + 4, comparison);
        }
        index += 1;
    }
}

fn high_mask_comparison(window: &[Instruction], references: &OperandReferences) -> Option<[Instruction; 2]> {
    let [copy, and, load_mask, branch] = window else {
        unreachable!()
    };
    let move_operation = Operation::Move(IntegerWidth::U64);
    let and_operation = Operation::IntegerBinary {
        operation: IntegerBinaryOperation::Binary(BinaryOperation::And),
        width: IntegerWidth::U64,
    };
    let Operation::Branch(BranchOperation::Equality {
        width: IntegerWidth::U64,
        condition,
    }) = branch.opcode.operation()
    else {
        return None;
    };
    let (
        [Operand::VirtualRegister(masked), Operand::VirtualRegister(source)],
        [Operand::VirtualRegister(and_destination), Operand::Immediate(mask)],
        [
            Operand::VirtualRegister(mask_register),
            Operand::Immediate(compared_mask),
        ],
        [
            Operand::VirtualRegister(lhs),
            Operand::VirtualRegister(rhs),
            Operand::Label(label),
        ],
    ) = (
        copy.operands.as_slice(),
        and.operands.as_slice(),
        load_mask.operands.as_slice(),
        branch.operands.as_slice(),
    )
    else {
        return None;
    };
    let is_high_mask = *mask != 0 && (*mask as u64).leading_ones() + (*mask as u64).trailing_zeros() == u64::BITS;
    let selectable = copy.opcode.operation() == move_operation
        && and.opcode.operation() == and_operation
        && load_mask.opcode.operation() == move_operation
        && is_high_mask
        && mask == compared_mask
        && masked == and_destination
        && masked == lhs
        && mask_register == rhs
        && masked != source
        && mask_register != source
        && mask_register != masked
        && references.get(masked) == 3
        && references.get(mask_register) == 2;
    selectable.then(|| {
        let relation = match condition {
            EqualityCondition::Equal => ComparisonRelation::GreaterOrEqual,
            EqualityCondition::NotEqual => ComparisonRelation::Less,
        };
        [
            load_mask.clone(),
            Instruction {
                opcode: Operation::Branch(BranchOperation::Ordered {
                    width: IntegerWidth::U64,
                    relation,
                    signedness: IntegerSignedness::Unsigned,
                }),
                operands: vec![
                    Operand::VirtualRegister(source.clone()),
                    Operand::VirtualRegister(mask_register.clone()),
                    Operand::Label(label.clone()),
                ],
            },
        ]
    })
}

/// Tests whether a value has all bits of a tag mask without a masked copy of its tag, for targets that can do so.
pub(crate) fn select_all_bits_branches(instructions: &mut Vec<Instruction>) {
    let references = OperandReferences::count(instructions);
    rewrite_windows(instructions, 3, |window| {
        let [definition, and, branch] = window else {
            unreachable!()
        };
        let (
            [Operand::VirtualRegister(masked), source @ Operand::VirtualRegister(_)],
            [Operand::VirtualRegister(and_destination), Operand::Immediate(mask)],
            [
                Operand::VirtualRegister(compared),
                Operand::Immediate(compared_mask),
                label,
            ],
        ) = (
            definition.operands.as_slice(),
            and.operands.as_slice(),
            branch.operands.as_slice(),
        )
        else {
            return None;
        };
        let Operation::Branch(BranchOperation::Equality {
            width: IntegerWidth::U16,
            condition,
        }) = branch.opcode.operation()
        else {
            return None;
        };
        let (width, tested_bits) = match definition.opcode.operation() {
            Operation::ExtractTag => (IntegerWidth::U64, mask << 48),
            Operation::Move(IntegerWidth::U64) => (IntegerWidth::U32, *mask),
            _ => return None,
        };
        let selectable = and.opcode.operation()
            == (Operation::IntegerBinary {
                operation: IntegerBinaryOperation::Binary(BinaryOperation::And),
                width: IntegerWidth::U16,
            })
            && (1..=i64::from(u16::MAX)).contains(mask)
            && mask == compared_mask
            && masked == and_destination
            && masked == compared
            && references.get(masked) == 3;
        selectable.then(|| Instruction {
            opcode: Operation::AllBitsBranch { width, condition },
            operands: vec![source.clone(), Operand::Immediate(tested_bits), label.clone()],
        })
    });
}

/// Stores the low bits of a value from the value itself. Clearing its high bits first does not change what a store of
/// 32 bits or fewer writes.
pub(crate) fn store_low_bits_directly(instructions: &mut Vec<Instruction>) {
    let references = OperandReferences::count(instructions);
    rewrite_windows(instructions, 2, |window| {
        let [truncation, store] = window else { unreachable!() };
        let (
            [
                Operand::VirtualRegister(truncated),
                source @ Operand::VirtualRegister(_),
            ],
            [address, Operand::VirtualRegister(stored)],
        ) = (truncation.operands.as_slice(), store.operands.as_slice())
        else {
            return None;
        };
        let selectable = truncation.opcode.operation() == Operation::Move(IntegerWidth::U32)
            && matches!(
                store.opcode.operation(),
                Operation::Memory(MemoryOperation::Store(
                    MemoryWidth::Word | MemoryWidth::HalfWord | MemoryWidth::Byte
                ))
            )
            && truncated == stored
            && references.get(truncated) == 2;
        selectable.then(|| Instruction {
            opcode: store.opcode,
            operands: vec![address.clone(), source.clone()],
        })
    });
}

/// Converts the integer in a value to a double from the value itself, which needs only its low 32 bits.
pub(crate) fn convert_boxed_integers_directly(instructions: &mut Vec<Instruction>) {
    let mut definition_counts: HashMap<VirtualRegister, usize> = HashMap::default();
    for instruction in instructions.iter() {
        let description = instruction.opcode.description();
        for (index, operand) in instruction.operands.iter().enumerate() {
            if let Operand::VirtualRegister(register) = operand
                && !is_input(description.operand_kind(index, instruction.operands.len()))
            {
                *definition_counts.entry(register.clone()).or_default() += 1;
            }
        }
    }
    let has_one_definition = |register: &VirtualRegister| definition_counts.get(register) == Some(&1);
    let sources = instructions
        .iter()
        .filter_map(|instruction| match instruction.operands.as_slice() {
            [
                Operand::VirtualRegister(integer),
                source @ Operand::VirtualRegister(value),
            ] if instruction.opcode.operation() == Operation::UnboxInt32
                && has_one_definition(integer)
                && has_one_definition(value) =>
            {
                Some((integer.clone(), source.clone()))
            }
            _ => None,
        })
        .collect::<HashMap<_, _>>();
    let conversion = Operation::Float(FloatingPointOperation::Convert(FloatConversion::Int32ToFloat64));
    for instruction in instructions.iter_mut() {
        if instruction.opcode.operation() == conversion
            && let Some(Operand::VirtualRegister(integer)) = instruction.operands.get(1)
            && let Some(source) = sources.get(integer)
        {
            instruction.operands[1] = source.clone();
        }
    }
    let references = OperandReferences::count(instructions);
    instructions.retain(|instruction| match instruction.operands.as_slice() {
        [Operand::VirtualRegister(integer), _] if instruction.opcode.operation() == Operation::UnboxInt32 => {
            !sources.contains_key(integer) || references.get(integer) > 1
        }
        _ => true,
    });
}

/// Whether an operand of a kind is only read.
fn is_input(kind: Option<OperandKind>) -> bool {
    matches!(
        kind,
        Some(
            OperandKind::GprIn
                | OperandKind::GprInOrImm
                | OperandKind::GprInOrMemory
                | OperandKind::GprInOrImmOrMemory
                | OperandKind::FprIn
                | OperandKind::RegisterIn
        )
    )
}

/// Drops the high bits of a value that is shifted right anyway with another shift, where the mask to do so is too wide
/// to be an immediate on x86-64.
pub(crate) fn select_shifts_for_wide_masks(instructions: &mut [Instruction]) {
    let references = OperandReferences::count(instructions);
    let binary = |operation| Operation::IntegerBinary {
        operation,
        width: IntegerWidth::U64,
    };
    let shift_right = binary(IntegerBinaryOperation::Shift(ShiftOperation::RightLogical));
    for index in 0..instructions.len().saturating_sub(2) {
        let [and, copy, shift] = &mut instructions[index..index + 3] else {
            unreachable!()
        };
        let (
            [Operand::VirtualRegister(masked), Operand::Immediate(mask)],
            [Operand::VirtualRegister(destination), Operand::VirtualRegister(source)],
            [Operand::VirtualRegister(shifted), Operand::Immediate(count)],
        ) = (
            and.operands.as_mut_slice(),
            copy.operands.as_slice(),
            shift.operands.as_mut_slice(),
        )
        else {
            continue;
        };
        let unmasked_bits = i64::from((*mask as u64).leading_zeros());
        let mask_bits = i64::from((*mask as u64).trailing_ones());
        // NB: The masked value is defined, masked and copied. Any other use needs the value in place.
        let selectable = and.opcode.operation() == binary(IntegerBinaryOperation::Binary(BinaryOperation::And))
            && copy.opcode.operation() == Operation::Move(IntegerWidth::U64)
            && shift.opcode.operation() == shift_right
            && i32::try_from(*mask).is_err()
            && unmasked_bits + mask_bits == i64::from(u64::BITS)
            && unmasked_bits > 0
            && masked == source
            && destination == shifted
            && destination != masked
            && (0..mask_bits).contains(count)
            && references.get(masked) == 3;
        if !selectable {
            continue;
        }
        and.opcode = binary(IntegerBinaryOperation::Shift(ShiftOperation::Left));
        *mask = unmasked_bits;
        *count += unmasked_bits;
    }
}

fn address_register_operand(register: &AddressRegister) -> Operand {
    match register {
        AddressRegister::Virtual(register) => Operand::VirtualRegister(register.clone()),
        AddressRegister::Interpreter(register) => Operand::InterpreterRegister(*register),
        AddressRegister::Physical(register) => Operand::PhysicalRegister(*register),
    }
}

fn virtual_scaled_index(address: &MemoryAddress) -> Option<(&VirtualRegister, i64)> {
    if address.displacement.is_some() {
        return None;
    }
    let Some(AddressRegister::Virtual(index)) = &address.index else {
        return None;
    };
    let Some(AddressScale::Immediate(scale)) = &address.scale else {
        return None;
    };
    Some((index, *scale))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_layout_constant(name: &str, value: i64) -> crate::frontend::layout::LayoutConstant {
        crate::frontend::layout::LayoutConstants::from_values([(name.to_string(), value)])
            .get(name)
            .unwrap()
    }

    fn instruction(operation: Operation, operands: impl IntoIterator<Item = Operand>) -> Instruction {
        Instruction {
            opcode: operation,
            operands: operands.into_iter().collect(),
        }
    }

    fn register(name: &str) -> Operand {
        Operand::VirtualRegister(name.into())
    }

    fn label(name: &str) -> Operand {
        Operand::Label(name.into())
    }

    fn move64(destination: &str, source: &str) -> Instruction {
        instruction(
            Operation::Move(IntegerWidth::U64),
            [register(destination), register(source)],
        )
    }

    fn assert_nonzero(register_name: &str) -> Instruction {
        instruction(Operation::AssertNonzero, [register(register_name)])
    }

    fn add64(destination: &str, rhs: Operand) -> Instruction {
        instruction(
            Operation::IntegerBinary {
                operation: IntegerBinaryOperation::Binary(BinaryOperation::Add),
                width: IntegerWidth::U64,
            },
            [register(destination), rhs],
        )
    }

    fn multiply64(destination: &str, lhs: &str, rhs: Operand) -> Instruction {
        instruction(
            Operation::IntegerBinary {
                operation: IntegerBinaryOperation::Binary(BinaryOperation::Multiply),
                width: IntegerWidth::U64,
            },
            [register(destination), register(lhs), rhs],
        )
    }

    fn store64(address: Operand, value: &str) -> Instruction {
        instruction(Operation::store(MemoryWidth::DoubleWord), [address, register(value)])
    }

    fn load_effective_address(destination: &str, address: Operand) -> Instruction {
        instruction(Operation::LoadEffectiveAddress, [register(destination), address])
    }

    fn floating_point_register(name: &str) -> Operand {
        Operand::VirtualRegister(VirtualRegister::with_class(
            name,
            crate::types::RegisterClass::FloatingPoint,
        ))
    }

    fn address(
        base: &str,
        index: Option<&str>,
        scale: Option<i64>,
        displacement: Option<AddressDisplacement>,
    ) -> Operand {
        Operand::Address(MemoryAddress {
            base: AddressRegister::named(base),
            index: index.map(AddressRegister::named),
            scale: scale.map(AddressScale::Immediate),
            displacement,
        })
    }

    fn evaluate_integer_listing(instructions: &[Instruction]) -> Vec<u64> {
        let mut registers = HashMap::default();
        let mut stored = Vec::new();
        let value = |operand: &Operand, registers: &HashMap<VirtualRegister, u64>| match operand {
            Operand::VirtualRegister(register) => registers[register],
            Operand::Immediate(immediate) => *immediate as u64,
            _ => panic!("unsupported oracle operand: {operand:?}"),
        };
        for instruction in instructions {
            match (instruction.opcode.operation(), instruction.operands.as_slice()) {
                (Operation::Move(IntegerWidth::U64), [Operand::VirtualRegister(destination), source]) => {
                    registers.insert(destination.clone(), value(source, &registers));
                }
                (
                    Operation::IntegerBinary {
                        operation: IntegerBinaryOperation::Binary(BinaryOperation::Add),
                        width: IntegerWidth::U64,
                    },
                    [Operand::VirtualRegister(destination), rhs],
                ) => {
                    let result = value(&Operand::VirtualRegister(destination.clone()), &registers)
                        .wrapping_add(value(rhs, &registers));
                    registers.insert(destination.clone(), result);
                }
                (
                    Operation::IntegerBinary {
                        operation: IntegerBinaryOperation::Binary(BinaryOperation::Xor),
                        width: IntegerWidth::U64,
                    },
                    [Operand::VirtualRegister(destination), rhs],
                ) => {
                    let result = if rhs == &Operand::VirtualRegister(destination.clone()) {
                        0
                    } else {
                        value(&Operand::VirtualRegister(destination.clone()), &registers) ^ value(rhs, &registers)
                    };
                    registers.insert(destination.clone(), result);
                }
                (
                    Operation::LoadEffectiveAddress,
                    [
                        Operand::VirtualRegister(destination),
                        Operand::Address(MemoryAddress {
                            base: AddressRegister::Virtual(base),
                            index: None,
                            scale: None,
                            displacement: Some(AddressDisplacement::Immediate(displacement)),
                        }),
                    ],
                ) => {
                    registers.insert(destination.clone(), registers[base].wrapping_add(*displacement as u64));
                }
                (Operation::StoreOperand, [Operand::Immediate(_), source]) => {
                    stored.push(value(source, &registers));
                }
                _ => panic!("unsupported oracle instruction: {instruction:?}"),
            }
        }
        stored
    }

    #[test]
    fn uses_the_vm_register_for_address_only_copies() {
        let vm = crate::target::registers::aarch64::X20;
        let load = instruction(Operation::LoadVm, [register("vm")]);
        let store = store64(
            address("vm", None, None, Some(AddressDisplacement::Immediate(16))),
            "value",
        );
        let mut instructions = vec![load.clone(), store.clone(), store.clone()];
        use_pinned_vm_in_addresses(&mut instructions, vm);
        assert_eq!(instructions.len(), 2);
        for instruction in instructions {
            let Operand::Address(address) = &instruction.operands[0] else {
                panic!()
            };
            assert_eq!(address.base, AddressRegister::Physical(vm));
            assert_eq!(address.displacement, Some(AddressDisplacement::Immediate(16)));
        }

        for other in [move64("dest", "vm"), move64("vm", "value")] {
            let mut instructions = vec![load.clone(), other.clone(), store.clone()];
            use_pinned_vm_in_addresses(&mut instructions, vm);
            assert_eq!(instructions.len(), 3);
            assert_eq!(instructions[0].opcode.operation(), Operation::LoadVm);
            assert_eq!(instructions[1].operands, other.operands);
            assert_eq!(instructions[2].operands, store.operands);
        }
    }

    #[test]
    fn integer_peepholes_preserve_randomized_listings() {
        let mut random_state = 0xbb67ae8584caa73bu64;
        let mut random = || {
            random_state = random_state.wrapping_mul(2862933555777941757).wrapping_add(3037000493);
            random_state
        };

        for _ in 0..250 {
            let mut instructions = vec![instruction(
                Operation::Move(IntegerWidth::U64),
                [register("ssa_0"), Operand::Immediate(random() as i64)],
            )];
            let mut current = "ssa_0".to_string();
            for index in 1..=(random() % 30 + 1) {
                let next = format!("ssa_{index}");
                match random() % 3 {
                    0 => instructions.push(move64(&next, &current)),
                    1 => {
                        instructions.push(move64(&next, &current));
                        instructions.push(add64(&next, Operand::Immediate(random() as i64)));
                    }
                    _ => instructions.push(instruction(
                        Operation::Move(IntegerWidth::U64),
                        [register(&next), Operand::Immediate(0)],
                    )),
                }
                current = next;
            }
            instructions.push(instruction(
                Operation::StoreOperand,
                [Operand::Immediate(0), register(&current)],
            ));

            let expected = evaluate_integer_listing(&instructions);
            propagate_single_assignment_copies(&mut instructions);
            select_copy_add_immediates(&mut instructions);
            select_zero_moves(&mut instructions);
            assert_eq!(evaluate_integer_listing(&instructions), expected);
        }
    }

    #[test]
    fn inverts_branches_over_jumps() {
        let mut instructions = vec![
            instruction(
                Operation::branch_zero(IntegerWidth::U64, ZeroCondition::Zero),
                [register("value"), label("failure")],
            ),
            instruction(
                Operation::Control(crate::intrinsic::ControlOperation::JumpLabel),
                [label("success")],
            ),
            instruction(Operation::Label, [label("failure")]),
        ];

        invert_branches_over_jumps(&mut instructions);

        assert_eq!(instructions.len(), 2);
        assert_eq!(
            instructions[0].opcode.operation(),
            Operation::branch_zero(IntegerWidth::U64, ZeroCondition::NonZero),
        );
        assert!(matches!(
            instructions[0].operands.last(),
            Some(Operand::Label(label)) if label.as_str() == "success"
        ));
    }

    #[test]
    fn removes_only_unreferenced_labels() {
        let mut instructions = vec![
            instruction(
                Operation::Control(crate::intrinsic::ControlOperation::JumpLabel),
                [label("used")],
            ),
            instruction(Operation::Label, [label("unused")]),
            instruction(Operation::Label, [label("used")]),
        ];

        remove_unreferenced_labels(&mut instructions);

        assert_eq!(instructions.len(), 2);
        assert!(matches!(
            instructions[1].operands.as_slice(),
            [Operand::Label(label)] if label.as_str() == "used"
        ));
    }

    #[test]
    fn removes_only_duplicate_full_width_nonzero_assertions() {
        for (width, condition, name, expected_count) in [
            (IntegerWidth::U64, ZeroCondition::Zero, "value", 1),
            (IntegerWidth::U32, ZeroCondition::Zero, "value", 2),
            (IntegerWidth::U64, ZeroCondition::NonZero, "value", 2),
            (IntegerWidth::U64, ZeroCondition::Zero, "other", 2),
        ] {
            let first = assert_nonzero("value");
            let second = instruction(
                Operation::AssertBranch(BranchOperation::Zero { width, condition }),
                [register(name), label("failure")],
            );
            let mut instructions = vec![first.clone(), second];
            eliminate_duplicate_nonzero_assertions(&mut instructions);
            assert_eq!(instructions.len(), expected_count);
            assert_eq!(instructions[0].opcode, first.opcode);
            assert_eq!(instructions[0].operands, first.operands);
        }
        let mut instructions = vec![
            assert_nonzero("value"),
            move64("value", "other"),
            assert_nonzero("value"),
        ];
        eliminate_duplicate_nonzero_assertions(&mut instructions);
        assert_eq!(instructions.len(), 3);
    }

    #[test]
    fn propagates_single_assignment_copy_chains() {
        let mut instructions = vec![
            instruction(
                Operation::load(MemoryWidth::DoubleWord, false),
                [register("ssa_source"), address("values", None, None, None)],
            ),
            move64("ssa_copy", "ssa_source"),
            move64("ssa_result", "ssa_copy"),
            assert_nonzero("ssa_result"),
        ];

        propagate_single_assignment_copies(&mut instructions);

        assert!(
            !instructions
                .iter()
                .any(|instruction| instruction.opcode.operation() == Operation::Move(IntegerWidth::U64))
        );
        assert_eq!(instructions.last().unwrap().operands, [register("ssa_source")]);
    }

    #[test]
    fn propagates_single_assignment_float_copies() {
        let mut instructions = vec![
            instruction(
                Operation::FloatMove,
                vec![
                    floating_point_register("ssa_copy"),
                    floating_point_register("ssa_source"),
                ],
            ),
            instruction(
                Operation::Branch(BranchOperation::Float(
                    crate::target::description::FloatCondition::Equal,
                )),
                vec![
                    floating_point_register("ssa_copy"),
                    floating_point_register("ssa_copy"),
                    label("done"),
                ],
            ),
        ];

        propagate_single_assignment_copies(&mut instructions);

        assert!(
            !instructions
                .iter()
                .any(|instruction| { instruction.opcode.operation() == Operation::FloatMove })
        );
        assert_eq!(
            instructions.last().unwrap().operands[0],
            floating_point_register("ssa_source")
        );
        assert_eq!(
            instructions.last().unwrap().operands[1],
            floating_point_register("ssa_source")
        );
    }

    #[test]
    fn preserves_float_copies_between_register_classes() {
        let mut instructions = vec![instruction(
            Operation::FloatMove,
            vec![floating_point_register("ssa_double"), register("ssa_bits")],
        )];

        propagate_single_assignment_copies(&mut instructions);

        assert!(
            instructions
                .iter()
                .any(|instruction| { instruction.opcode.operation() == Operation::FloatMove })
        );
    }

    #[test]
    fn preserves_copies_into_abi_pinned_operands() {
        let mut instructions = vec![
            instruction(
                Operation::load(MemoryWidth::DoubleWord, false),
                vec![register("ssa_source"), address("values", None, None, None)],
            ),
            move64("ssa_argument", "ssa_source"),
            instruction(
                Operation::Call(crate::target::description::CallKind::Helper),
                [register("helper"), register("ssa_argument"), register("ssa_result")],
            ),
        ];

        propagate_single_assignment_copies(&mut instructions);

        assert!(instructions.iter().any(|instruction| {
            instruction.opcode.operation() == Operation::Move(IntegerWidth::U64)
                && instruction.operands == [register("ssa_argument"), register("ssa_source")]
        }));
    }

    #[test]
    fn preserves_copies_out_of_abi_pinned_results() {
        let mut instructions = vec![
            instruction(
                Operation::Call(crate::target::description::CallKind::RawNative),
                [
                    register("ssa_function"),
                    register("ssa_payload"),
                    register("ssa_variant"),
                ],
            ),
            move64("ssa_saved", "ssa_payload"),
            assert_nonzero("ssa_saved"),
        ];

        propagate_single_assignment_copies(&mut instructions);

        assert!(instructions.iter().any(|instruction| {
            instruction.opcode.operation() == Operation::Move(IntegerWidth::U64)
                && instruction.operands == [register("ssa_saved"), register("ssa_payload")]
        }));
    }

    #[test]
    fn selects_single_instruction_copy_adds() {
        let mut instructions = vec![move64("next", "index"), add64("next", Operand::Immediate(1))];

        select_copy_add_immediates(&mut instructions);

        assert_eq!(instructions.len(), 1);
        assert_eq!(instructions[0].opcode.operation(), Operation::LoadEffectiveAddress,);
        assert_eq!(
            instructions[0].operands,
            [
                register("next"),
                address("index", None, None, Some(AddressDisplacement::Immediate(1))),
            ]
        );
    }

    #[test]
    fn fuses_adjacent_indexed_sequence_stores() {
        let indexed = |index: &str| address("values", Some(index), Some(8), None);
        let mut instructions = vec![
            load_effective_address(
                "next",
                address("index", None, None, Some(AddressDisplacement::Immediate(1))),
            ),
            store64(indexed("index"), "first"),
            store64(indexed("next"), "second"),
        ];

        fuse_adjacent_sequence_stores(&mut instructions);

        assert_eq!(instructions.len(), 2);
        assert_eq!(
            instructions[1].opcode.operation(),
            Operation::StorePairIndexed(PairWidth::DoubleWord),
        );
        assert_eq!(
            instructions[1].operands,
            [
                Operand::InterpreterRegister(crate::types::InterpreterRegister::Values),
                register("index"),
                Operand::Immediate(8),
                register("first"),
                register("second"),
            ]
        );
    }

    #[test]
    fn selects_zero_idioms() {
        let mut instructions = vec![instruction(
            Operation::Move(IntegerWidth::U64),
            [register("value"), Operand::Immediate(0)],
        )];

        select_zero_moves(&mut instructions);

        assert_eq!(
            instructions[0].opcode.operation(),
            Operation::IntegerBinary {
                operation: IntegerBinaryOperation::Binary(BinaryOperation::Xor),
                width: IntegerWidth::U64,
            },
        );
        assert_eq!(instructions[0].operands, [register("value"), register("value")]);
    }

    #[test]
    fn fuses_or32_with_a_sign_branch() {
        let mut instructions = vec![
            instruction(
                Operation::IntegerBinary {
                    operation: IntegerBinaryOperation::Binary(BinaryOperation::Or),
                    width: IntegerWidth::U32,
                },
                vec![register("result"), register("lhs"), register("rhs")],
            ),
            instruction(
                Operation::branch_sign(IntegerWidth::U32, SignCondition::Negative),
                [register("result"), label("negative")],
            ),
        ];

        fuse_or32_sign_branches(&mut instructions);

        assert_eq!(instructions.len(), 1);
        assert_eq!(
            instructions[0].opcode.operation(),
            Operation::Or32Branch(SignCondition::Negative),
        );
        assert_eq!(
            instructions[0].operands,
            [register("result"), register("lhs"), register("rhs"), label("negative"),]
        );
    }

    #[test]
    fn fuses_scaled_integer_additions_into_addresses() {
        let mut instructions = vec![
            multiply64("product", "index", Operand::Immediate(4)),
            move64("address", "base"),
            add64("address", register("product")),
        ];

        fuse_scaled_addresses(&mut instructions);

        assert_eq!(
            instructions[0].operands,
            vec![register("address"), address("base", Some("index"), Some(4), None),]
        );
        assert_eq!(instructions[0].opcode.operation(), Operation::LoadEffectiveAddress,);
        assert_eq!(instructions.len(), 1);
    }

    #[test]
    fn preserves_scaled_values_with_additional_uses() {
        let mut instructions = vec![
            multiply64("product", "index", Operand::Immediate(4)),
            move64("address", "base"),
            add64("address", register("product")),
            assert_nonzero("product"),
        ];

        fuse_scaled_addresses(&mut instructions);

        assert_eq!(
            instructions[0].opcode.operation(),
            Operation::IntegerBinary {
                operation: IntegerBinaryOperation::Binary(BinaryOperation::Multiply),
                width: IntegerWidth::U64,
            },
        );
        assert_eq!(instructions.len(), 4);
    }

    #[test]
    fn folds_indexed_stores_into_offset_addresses() {
        let mut instructions = vec![
            load_effective_address(
                "address",
                address(
                    "base",
                    None,
                    None,
                    Some(AddressDisplacement::LayoutConstant(test_layout_constant(
                        "FIELD_OFFSET",
                        24,
                    ))),
                ),
            ),
            store64(address("address", Some("index"), Some(8), None), "value"),
        ];

        fuse_indexed_offset_stores(&mut instructions);

        assert_eq!(instructions.len(), 1);
        assert_eq!(instructions[0].opcode.operation(), Operation::Store64IndexedOffset,);
        assert_eq!(
            instructions[0].operands,
            [
                register("base"),
                register("index"),
                Operand::Immediate(8),
                Operand::LayoutConstant(test_layout_constant("FIELD_OFFSET", 24,)),
                register("value"),
            ]
        );
    }

    fn binary(operation: IntegerBinaryOperation, width: IntegerWidth, destination: &str, rhs: i64) -> Instruction {
        instruction(
            Operation::IntegerBinary { operation, width },
            [register(destination), Operand::Immediate(rhs)],
        )
    }

    fn and(width: IntegerWidth, destination: &str, mask: i64) -> Instruction {
        binary(
            IntegerBinaryOperation::Binary(BinaryOperation::And),
            width,
            destination,
            mask,
        )
    }

    fn shift_right(destination: &str, count: i64) -> Instruction {
        binary(
            IntegerBinaryOperation::Shift(ShiftOperation::RightLogical),
            IntegerWidth::U64,
            destination,
            count,
        )
    }

    fn move_immediate(destination: &str, value: i64) -> Instruction {
        instruction(
            Operation::Move(IntegerWidth::U64),
            [register(destination), Operand::Immediate(value)],
        )
    }

    fn branch_if_equal(width: IntegerWidth, lhs: &str, rhs: Operand) -> Instruction {
        instruction(
            Operation::Branch(BranchOperation::Equality {
                width,
                condition: EqualityCondition::Equal,
            }),
            [register(lhs), rhs, label(".target")],
        )
    }

    #[track_caller]
    fn assert_unchanged(pass: impl Fn(&mut Vec<Instruction>), instructions: Vec<Instruction>) {
        let mut rewritten = instructions.clone();
        pass(&mut rewritten);
        assert_eq!(format!("{rewritten:?}"), format!("{instructions:?}"));
    }

    fn offset(displacement: i64) -> Option<AddressDisplacement> {
        Some(AddressDisplacement::Immediate(displacement))
    }

    fn ssa_register(index: u32) -> VirtualRegister {
        VirtualRegister::ssa(
            crate::identity::HandlerId::new(0),
            index,
            index as usize,
            crate::types::RegisterClass::GeneralPurpose,
        )
    }

    fn ssa(index: u32) -> Operand {
        Operand::VirtualRegister(ssa_register(index))
    }

    fn ssa_address(
        base: u32,
        index: Option<u32>,
        scale: Option<i64>,
        displacement: Option<AddressDisplacement>,
    ) -> Operand {
        Operand::Address(MemoryAddress {
            base: AddressRegister::Virtual(ssa_register(base)),
            index: index.map(|index| AddressRegister::Virtual(ssa_register(index))),
            scale: scale.map(AddressScale::Immediate),
            displacement,
        })
    }

    /// Computes an address from register 0 into register 1.
    fn compute_address(
        index: Option<u32>,
        scale: Option<i64>,
        displacement: Option<AddressDisplacement>,
    ) -> Instruction {
        instruction(
            Operation::LoadEffectiveAddress,
            [ssa(1), ssa_address(0, index, scale, displacement)],
        )
    }

    fn load_ssa(destination: u32, address: Operand) -> Instruction {
        instruction(
            Operation::Memory(MemoryOperation::Load {
                width: MemoryWidth::DoubleWord,
                signed: false,
            }),
            [ssa(destination), address],
        )
    }

    #[test]
    fn folds_effective_addresses_into_all_their_accesses() {
        let mut instructions = vec![
            compute_address(None, None, offset(16)),
            load_ssa(2, ssa_address(1, None, None, offset(8))),
            instruction(
                Operation::store(MemoryWidth::DoubleWord),
                [ssa_address(1, None, None, None), ssa(2)],
            ),
        ];

        fold_effective_addresses(&mut instructions);

        assert_eq!(instructions.len(), 2);
        assert_eq!(instructions[0].operands[1], ssa_address(0, None, None, offset(24)));
        assert_eq!(instructions[1].operands[0], ssa_address(0, None, None, offset(16)));

        let mut instructions = vec![
            compute_address(Some(3), Some(8), None),
            load_ssa(2, ssa_address(1, None, None, None)),
        ];
        fold_effective_addresses(&mut instructions);
        assert_eq!(instructions.len(), 1);
        assert_eq!(instructions[0].operands[1], ssa_address(0, Some(3), Some(8), None));
    }

    #[test]
    fn preserves_effective_addresses_that_accesses_cannot_replace() {
        let compute = || compute_address(None, None, offset(16));
        let load = || load_ssa(2, ssa_address(1, None, None, None));

        // The address is used as a value.
        assert_unchanged(
            fold_effective_addresses,
            vec![compute(), load(), instruction(Operation::AssertNonzero, [ssa(1)])],
        );
        // The base changes before the access.
        assert_unchanged(
            fold_effective_addresses,
            vec![
                compute(),
                instruction(
                    Operation::IntegerBinary {
                        operation: IntegerBinaryOperation::Binary(BinaryOperation::Add),
                        width: IntegerWidth::U64,
                    },
                    [ssa(0), Operand::Immediate(8)],
                ),
                load(),
            ],
        );
        // The access may run without the computation.
        assert_unchanged(
            fold_effective_addresses,
            vec![compute(), instruction(Operation::Label, [label(".target")]), load()],
        );
        // No instruction can encode the displacement.
        assert_unchanged(
            fold_effective_addresses,
            vec![compute_address(None, None, offset(1 << 20)), load()],
        );
        // No instruction can scale the index by anything but the size of the access.
        assert_unchanged(
            fold_effective_addresses,
            vec![compute_address(Some(3), Some(4), None), load()],
        );
    }

    #[test]
    fn selects_register_additions_only_for_separate_registers() {
        let mut instructions = vec![move64("sum", "lhs"), add64("sum", register("rhs"))];
        select_register_additions(&mut instructions);
        assert_eq!(instructions.len(), 1);
        assert_eq!(
            instructions[0].operands,
            [register("sum"), address("lhs", Some("rhs"), None, None)]
        );

        assert_unchanged(
            select_register_additions,
            vec![move64("sum", "lhs"), add64("sum", register("sum"))],
        );
    }

    #[test]
    fn compares_values_with_high_masks_directly() {
        let mask = 0xfff8_u64 << 48;
        let check = |mask: u64, compared_mask: u64| {
            vec![
                move64("masked", "value"),
                and(IntegerWidth::U64, "masked", mask as i64),
                move_immediate("mask", compared_mask as i64),
                branch_if_equal(IntegerWidth::U64, "masked", register("mask")),
            ]
        };
        let mut instructions = check(mask, mask);

        select_high_mask_comparisons(&mut instructions);

        assert_eq!(instructions.len(), 2);
        assert_eq!(
            instructions[1].opcode.operation(),
            Operation::Branch(BranchOperation::Ordered {
                width: IntegerWidth::U64,
                relation: ComparisonRelation::GreaterOrEqual,
                signedness: IntegerSignedness::Unsigned,
            })
        );
        assert_eq!(
            instructions[1].operands,
            [register("value"), register("mask"), label(".target")]
        );
        for value in [0, 1, mask - 1, mask, mask + 1, mask | 0xffff, 0xfff0 << 48, u64::MAX] {
            assert_eq!(value & mask == mask, value >= mask);
        }

        // Bits below a gap in the mask do not order values.
        assert_unchanged(select_high_mask_comparisons, check(0xfff9 << 48, 0xfff9 << 48));
        assert_unchanged(select_high_mask_comparisons, check(mask, 0xfff0 << 48));
        // The masked value has another use.
        let mut reused = check(mask, mask);
        reused.push(assert_nonzero("masked"));
        assert_unchanged(select_high_mask_comparisons, reused);
    }

    #[test]
    fn branches_on_all_bits_of_a_tag_without_a_copy() {
        let check = |mask, compared_mask| {
            vec![
                instruction(Operation::ExtractTag, [register("tag"), register("value")]),
                and(IntegerWidth::U16, "tag", mask),
                branch_if_equal(IntegerWidth::U16, "tag", Operand::Immediate(compared_mask)),
            ]
        };
        let mut instructions = check(0xfff8, 0xfff8);

        select_all_bits_branches(&mut instructions);

        assert_eq!(instructions.len(), 1);
        assert_eq!(
            instructions[0].opcode.operation(),
            Operation::AllBitsBranch {
                width: IntegerWidth::U64,
                condition: EqualityCondition::Equal,
            }
        );
        assert_eq!(
            instructions[0].operands,
            [register("value"), Operand::Immediate(0xfff8 << 48), label(".target")]
        );

        assert_unchanged(select_all_bits_branches, check(0xfff8, 0xfff0));
        let mut reused = check(0xfff8, 0xfff8);
        reused.push(assert_nonzero("tag"));
        assert_unchanged(select_all_bits_branches, reused);
    }

    #[test]
    fn stores_low_bits_without_clearing_the_others_first() {
        let truncate = || instruction(Operation::Move(IntegerWidth::U32), [register("low"), register("value")]);
        let store = |width| {
            instruction(
                Operation::store(width),
                [address("base", None, None, None), register("low")],
            )
        };
        for width in [MemoryWidth::Word, MemoryWidth::HalfWord, MemoryWidth::Byte] {
            let mut instructions = vec![truncate(), store(width)];
            store_low_bits_directly(&mut instructions);
            assert_eq!(instructions.len(), 1);
            assert_eq!(instructions[0].operands[1], register("value"));
        }

        assert_unchanged(
            store_low_bits_directly,
            vec![truncate(), store(MemoryWidth::DoubleWord)],
        );
        assert_unchanged(
            store_low_bits_directly,
            vec![truncate(), store(MemoryWidth::Word), assert_nonzero("low")],
        );
    }

    #[test]
    fn converts_boxed_integers_without_unboxing_them_first() {
        let unbox = || instruction(Operation::UnboxInt32, [register("integer"), register("value")]);
        let convert = || {
            instruction(
                Operation::Float(FloatingPointOperation::Convert(FloatConversion::Int32ToFloat64)),
                [floating_point_register("double"), register("integer")],
            )
        };

        let mut instructions = vec![move64("value", "input"), unbox(), convert()];
        convert_boxed_integers_directly(&mut instructions);
        assert_eq!(instructions.len(), 2);
        assert_eq!(instructions[1].operands[1], register("value"));

        // The integer has another use.
        let mut instructions = vec![move64("value", "input"), unbox(), convert(), assert_nonzero("integer")];
        convert_boxed_integers_directly(&mut instructions);
        assert_eq!(instructions.len(), 4);

        // The integer or the value may be another one by the time of the conversion.
        assert_unchanged(
            convert_boxed_integers_directly,
            vec![
                move64("value", "input"),
                unbox(),
                add64("integer", Operand::Immediate(1)),
                convert(),
            ],
        );
        assert_unchanged(
            convert_boxed_integers_directly,
            vec![move64("value", "first"), unbox(), move64("value", "second"), convert()],
        );
    }

    #[test]
    fn replaces_wide_masks_before_shifts_only_if_they_keep_all_low_bits() {
        let low_mask = (1_i64 << 40) - 1;
        let extract = |mask, count| {
            vec![
                move64("masked", "value"),
                and(IntegerWidth::U64, "masked", mask),
                move64("card", "masked"),
                shift_right("card", count),
            ]
        };
        let pass = |instructions: &mut Vec<Instruction>| select_shifts_for_wide_masks(instructions);
        let mut instructions = extract(low_mask, 9);

        pass(&mut instructions);

        assert_eq!(instructions[1].operands[1], Operand::Immediate(24));
        assert_eq!(instructions[3].operands[1], Operand::Immediate(33));
        for value in [0, 511, 512, low_mask as u64, 0xfff9_1234_5678_9abc, u64::MAX] {
            assert_eq!((value & low_mask as u64) >> 9, value << 24 >> 33);
        }

        assert_unchanged(pass, extract(low_mask - 1, 9));
        assert_unchanged(pass, extract(low_mask, 40));
        assert_unchanged(pass, extract(0xffff, 9));
        let mut reused = extract(low_mask, 9);
        reused.push(assert_nonzero("masked"));
        assert_unchanged(pass, reused);
    }
}
