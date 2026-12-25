/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Expansion of AArch64 bit branches whose targets are out of their range.

use super::{FlagEffect, Opcode};
use crate::hash::{HashMap, HashSet};
use crate::low_ir::Label;
use crate::target::description::TestCondition;
use crate::target::ir::{MachineCondition, MachineFunction, MachineInstruction, MachineOpcode, MachineOperand};
use crate::{CompileError, CompileStage};

/// How many instructions a bit branch reaches in either direction, less one for the edge of its range.
const BIT_BRANCH_RANGE: usize = (1 << 13) - 1;

/// How many instructions the alignment of a handler may add before it.
const MAX_HANDLER_PADDING: usize = 3;

/// Tests a bit with an instruction of its own where the target of a bit branch is too far away.
///
/// Conditional branches on flags reach 1 MiB, bit branches only 32 KiB. The distances here are upper bounds, from every
/// bit branch taking two instructions and every handler the most padding, so that no expansion moves another target out
/// of range.
///
/// The added instruction overwrites the flags, so it is an error if anything after such a branch still reads older ones.
pub(crate) fn expand_distant_bit_branches(functions: &mut [MachineFunction]) -> Result<(), CompileError> {
    let layout = Layout::of(functions);
    for (index, function) in functions.iter_mut().enumerate() {
        let sections = [
            (Section::Hot, &function.hot_instructions),
            (Section::Cold, &function.cold_instructions),
        ];
        let mut expanded_sections = Vec::with_capacity(sections.len());
        for (section, instructions) in sections {
            let mut position = layout.sections[&(index, section)];
            let mut expanded = Vec::with_capacity(instructions.len());
            for (instruction_index, instruction) in instructions.iter().enumerate() {
                match bit_branch(instruction) {
                    Some(branch) if layout.distance(index, position, &branch.target) > BIT_BRANCH_RANGE => {
                        if reads_flags_from_before(function, section, instruction_index) {
                            return Err(CompileError::new(
                                CompileStage::Finalization,
                                Some(&function.name),
                                "a bit branch to a distant target would overwrite flags that are still in use",
                            ));
                        }
                        expanded.extend(branch.expand());
                    }
                    _ => expanded.push(instruction.clone()),
                }
                position += maximum_size(instruction);
            }
            expanded_sections.push(expanded);
        }
        [function.hot_instructions, function.cold_instructions] = expanded_sections
            .try_into()
            .expect("a function has a hot and a cold section");
    }
    Ok(())
}

/// Whether any path from an instruction reads the flags as they were at that instruction.
///
/// No flags are in use between handlers.
fn reads_flags_from_before(function: &MachineFunction, section: Section, index: usize) -> bool {
    let sections = [
        &function.hot_instructions,
        &function.cold_instructions,
        &function.assertion_traps,
    ];
    let labels = sections
        .iter()
        .enumerate()
        .flat_map(|(section, instructions)| {
            instructions
                .iter()
                .enumerate()
                .filter(|(_, instruction)| instruction.opcode.aarch64() == Opcode::Label)
                .filter_map(move |(index, instruction)| match instruction.operand(0) {
                    MachineOperand::Label(label) => Some((label, (section, index))),
                    _ => None,
                })
        })
        .collect::<HashMap<_, _>>();
    let successors = |(section, index): (usize, usize), instruction: &MachineInstruction| {
        let next = (!instruction.opcode.aarch64().ends_control_flow()).then_some((section, index + 1));
        let targets = instruction.operands.iter().filter_map(|operand| match operand {
            MachineOperand::Label(label) => labels.get(label).copied(),
            _ => None,
        });
        next.into_iter().chain(targets).collect::<Vec<_>>()
    };

    let start = (section as usize, index);
    let mut pending = successors(start, &sections[start.0][start.1]);
    let mut visited = HashSet::default();
    while let Some(position) = pending.pop() {
        let Some(instruction) = sections[position.0].get(position.1) else {
            continue;
        };
        if !visited.insert(position) {
            continue;
        }
        match instruction.opcode.aarch64().flag_effect() {
            FlagEffect::Reads => return true,
            FlagEffect::Overwrites => {}
            FlagEffect::None => pending.extend(successors(position, instruction)),
        }
    }
    false
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Section {
    Hot = 0,
    Cold = 1,
}

enum Target {
    Label(Label),
    SlowPathTransfer,
}

struct BitBranch {
    value: MachineOperand,
    bit: u32,
    condition: TestCondition,
    target: Target,
}

impl BitBranch {
    fn expand(self) -> [MachineInstruction; 2] {
        let instruction = |opcode, operands| MachineInstruction {
            opcode: MachineOpcode::Aarch64(opcode),
            operands,
        };
        let condition = self
            .condition
            .select(MachineCondition::NotEqual, MachineCondition::Equal);
        let mask = (1_u64 << self.bit) as i64;
        [
            instruction(
                Opcode::Test64Immediate,
                vec![self.value, MachineOperand::Immediate(mask)],
            ),
            match self.target {
                Target::Label(label) => {
                    instruction(Opcode::BranchCondition(condition), vec![MachineOperand::Label(label)])
                }
                Target::SlowPathTransfer => {
                    instruction(Opcode::BranchConditionToSlowPathTransfer(condition), Vec::new())
                }
            },
        ]
    }
}

fn bit_branch(instruction: &MachineInstruction) -> Option<BitBranch> {
    let label = |index| match instruction.operand(index) {
        MachineOperand::Label(label) => Target::Label(label.clone()),
        _ => unreachable!("machine instruction operand kind was verified"),
    };
    let (bit, condition, target) = match instruction.opcode.aarch64() {
        Opcode::TestBitAndBranch { condition, .. } => {
            let bit = u32::try_from(instruction.immediate(1)).expect("tested bits are encodable");
            (bit, condition, label(2))
        }
        Opcode::BranchOnBit31(condition) => (31, condition.select(TestCondition::Set, TestCondition::Clear), label(1)),
        Opcode::BranchBitClearToSlowPathTransfer(bit) => {
            (u32::from(bit), TestCondition::Clear, Target::SlowPathTransfer)
        }
        _ => return None,
    };
    Some(BitBranch {
        value: instruction.operand(0).clone(),
        bit,
        condition,
        target,
    })
}

/// How many instructions of machine code an instruction may become.
fn maximum_size(instruction: &MachineInstruction) -> usize {
    match instruction.opcode.aarch64() {
        Opcode::Label => 0,
        _ if bit_branch(instruction).is_some() => 2,
        _ => 1,
    }
}

/// The highest position of every section and label, and of what follows the handlers, in instructions from the first handler.
struct Layout {
    sections: HashMap<(usize, Section), usize>,
    labels: HashMap<(usize, Label), usize>,
    end: usize,
}

impl Layout {
    /// Lays the functions out in the order that `emit_handlers()` does.
    fn of(functions: &[MachineFunction]) -> Self {
        let mut layout = Self {
            sections: HashMap::default(),
            labels: HashMap::default(),
            end: 0,
        };
        for (index, function) in functions.iter().enumerate().filter(|(_, function)| !function.is_cold) {
            layout.end += MAX_HANDLER_PADDING;
            layout.sections.insert((index, Section::Hot), layout.end);
            layout.append(index, &function.hot_instructions);
        }
        for (index, function) in functions.iter().enumerate() {
            if function.is_cold {
                layout.end += MAX_HANDLER_PADDING;
                layout.sections.insert((index, Section::Hot), layout.end);
                layout.append(index, &function.hot_instructions);
            }
            layout.sections.insert((index, Section::Cold), layout.end);
            layout.append(index, &function.cold_instructions);
        }
        for (index, function) in functions.iter().enumerate() {
            layout.append(index, &function.assertion_traps);
        }
        layout
    }

    fn append(&mut self, function: usize, instructions: &[MachineInstruction]) {
        for instruction in instructions {
            if instruction.opcode.aarch64() == Opcode::Label
                && let MachineOperand::Label(label) = instruction.operand(0)
            {
                self.labels.insert((function, label.clone()), self.end);
            }
            self.end += maximum_size(instruction);
        }
    }

    fn distance(&self, function: usize, position: usize, target: &Target) -> usize {
        let target = match target {
            Target::SlowPathTransfer => self.end,
            // NB: Labels of other functions are not known here, and may be anywhere.
            Target::Label(label) => match self.labels.get(&(function, label.clone())) {
                Some(position) => *position,
                None => return usize::MAX,
            },
        };
        target.abs_diff(position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::HandlerId;
    use crate::target::description::IntegerWidth;
    use crate::target::registers::aarch64::X0;

    fn instruction(opcode: Opcode, operands: Vec<MachineOperand>) -> MachineInstruction {
        MachineInstruction {
            opcode: MachineOpcode::Aarch64(opcode),
            operands,
        }
    }

    fn label(name: &str) -> MachineOperand {
        MachineOperand::Label(name.into())
    }

    fn compare() -> MachineInstruction {
        instruction(
            Opcode::CompareImmediate(IntegerWidth::U64),
            vec![MachineOperand::PhysicalRegister(X0), MachineOperand::Immediate(1)],
        )
    }

    fn branch_if_equal() -> MachineInstruction {
        instruction(Opcode::BranchCondition(MachineCondition::Equal), vec![label(".target")])
    }

    /// Expands a bit branch that has instructions around it, and others between it and its target.
    fn expand(
        before: Vec<MachineInstruction>,
        after: Vec<MachineInstruction>,
        distance: usize,
        at_target: Vec<MachineInstruction>,
    ) -> Result<Vec<Opcode>, CompileError> {
        let mut hot_instructions = before;
        hot_instructions.push(instruction(
            Opcode::TestBitAndBranch {
                width: IntegerWidth::U64,
                condition: TestCondition::Set,
            },
            vec![
                MachineOperand::PhysicalRegister(X0),
                MachineOperand::Immediate(3),
                label(".target"),
            ],
        ));
        hot_instructions.extend(after);
        let end = hot_instructions.len() + 1;
        hot_instructions.extend(vec![instruction(Opcode::Break, Vec::new()); distance]);
        hot_instructions.push(instruction(Opcode::Label, vec![label(".target")]));
        hot_instructions.extend(at_target);
        let mut functions = [MachineFunction {
            id: HandlerId::new(0),
            name: "Test".into(),
            is_cold: false,
            hot_instructions,
            cold_instructions: Vec::new(),
            assertion_traps: Vec::new(),
        }];
        expand_distant_bit_branches(&mut functions)?;
        Ok(functions[0].hot_instructions[..end]
            .iter()
            .map(|instruction| instruction.opcode.aarch64())
            .collect())
    }

    #[test]
    fn keeps_bit_branches_within_range() {
        let opcodes = expand(vec![compare()], vec![branch_if_equal()], 100, Vec::new()).unwrap();
        assert!(matches!(opcodes[1], Opcode::TestBitAndBranch { .. }));
    }

    #[test]
    fn tests_the_bit_apart_where_the_target_is_distant() {
        let opcodes = expand(Vec::new(), Vec::new(), BIT_BRANCH_RANGE, Vec::new()).unwrap();
        assert_eq!(
            opcodes,
            [
                Opcode::Test64Immediate,
                Opcode::BranchCondition(MachineCondition::NotEqual)
            ]
        );
    }

    #[test]
    fn rejects_overwriting_flags_that_are_in_use() {
        let after = expand(vec![compare()], vec![branch_if_equal()], BIT_BRANCH_RANGE, Vec::new());
        assert!(after.unwrap_err().message.contains("still in use"));
        let at_target = expand(vec![compare()], Vec::new(), BIT_BRANCH_RANGE, vec![branch_if_equal()]);
        assert!(at_target.unwrap_err().message.contains("still in use"));
    }

    #[test]
    fn knows_the_flags_of_generic_instructions() {
        let generic = |mnemonic| instruction(Opcode::Generic(mnemonic, [None; 4]), Vec::new());
        let expand_before = |after| expand(vec![compare()], after, BIT_BRANCH_RANGE, Vec::new());
        assert!(expand_before(vec![generic("csel")]).is_err());
        assert!(expand_before(vec![generic("add"), branch_if_equal()]).is_err());
        assert!(expand_before(vec![generic("cmp"), branch_if_equal()]).is_ok());
    }

    #[test]
    fn accepts_flags_that_are_set_again_before_their_next_use() {
        assert!(
            expand(
                vec![compare()],
                vec![compare(), branch_if_equal()],
                BIT_BRANCH_RANGE,
                Vec::new()
            )
            .is_ok()
        );
    }
}
