/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Puts off creating the environment of a function until something needs it.
//!
//! A function whose bindings are captured needs an environment as soon as it creates a closure, but many functions
//! return before they get there. In those, the captured bindings start out in locals, and the calls of the function
//! create no environment. The code creates it on the way to the first instruction that needs it, with the values that
//! the locals have by then.
//!
//! This goes over the finished code, since only that says which paths get to a closure. An instruction runs with the
//! environment in place if
//! - some path to it may have created a closure, so that the bindings may be shared, and
//! - something after it still uses the environment.
//!
//! Since everything after the environment came to be satisfies the first condition, there is only ever one of it. Code
//! that no longer uses it goes back to the environment around the function.

use std::sync::Arc;

use crate::ast::{FunctionKind, Name};
use crate::bytecode::executable_data::EnvironmentLayout;
use crate::bytecode::instruction::typed as op;
use crate::bytecode::instruction::{
    OpCode, instruction_is_terminator_from_opcode, instruction_length_from_bytes, visit_labels_from_bytes,
};
use crate::bytecode::operand::*;
use crate::bytecode::source_map::SourceOffset;
use crate::layout::environment::BINDING_FLAG_INITIALIZED_TO_UNDEFINED;
use crate::u32_from_usize;

use super::super::context::Generator;
use super::super::emitter::{BlockEncoder, OperandPosition};
use super::{Segment, UNBOUND};

/// Where the operands of the instructions are that this replaces.
const COORDINATE_OF_READ: usize = 4;
const DESTINATION_OF_READ: usize = 3;
const COORDINATE_OF_WRITE: usize = 1;
const SOURCE_OF_WRITE: usize = 4;
const DESTINATION_OF_CREATE_VARIABLE_ENVIRONMENT: usize = 1;
const LAYOUT_OF_CREATE_VARIABLE_ENVIRONMENT: usize = 2;

#[cfg(not(test))]
const _: () = {
    use crate::bytecode::op;
    use core::mem::offset_of;
    assert!(offset_of!(op::GetBinding, cache) == COORDINATE_OF_READ);
    assert!(offset_of!(op::GetInitializedBinding, cache) == COORDINATE_OF_READ);
    assert!(offset_of!(op::GetImmutableBinding, cache) == COORDINATE_OF_READ);
    assert!(offset_of!(op::GetBinding, dst) == DESTINATION_OF_READ);
    assert!(offset_of!(op::GetInitializedBinding, dst) == DESTINATION_OF_READ);
    assert!(offset_of!(op::GetImmutableBinding, dst) == DESTINATION_OF_READ);
    assert!(offset_of!(op::InitializeLexicalBinding, cache) == COORDINATE_OF_WRITE);
    assert!(offset_of!(op::SetLexicalBinding, cache) == COORDINATE_OF_WRITE);
    assert!(offset_of!(op::SetInitializedBinding, cache) == COORDINATE_OF_WRITE);
    assert!(offset_of!(op::InitializeLexicalBinding, src) == SOURCE_OF_WRITE);
    assert!(offset_of!(op::SetLexicalBinding, src) == SOURCE_OF_WRITE);
    assert!(offset_of!(op::SetInitializedBinding, src) == SOURCE_OF_WRITE);
    assert!(offset_of!(op::CreateVariableEnvironment, dst) == DESTINATION_OF_CREATE_VARIABLE_ENVIRONMENT);
    assert!(offset_of!(op::CreateVariableEnvironment, layout) == LAYOUT_OF_CREATE_VARIABLE_ENVIRONMENT);
};

/// What an instruction has to do with the environment.
#[derive(Clone, Copy)]
enum Use {
    None,
    /// Only runs with the environment in place.
    Needs,
    Reads(EnvironmentCoordinate),
    Writes {
        coordinate: EnvironmentCoordinate,
        /// Whether the binding may still be in its dead zone, which the instruction checks.
        is_checked: bool,
    },
    /// Goes back to an environment of the function, on the way out of a scope or at the start of a handler.
    Restores,
    /// Saves the environment that the function starts with.
    Saves,
    /// Creates the environment that the body has apart from the parameters.
    CreatesVariableEnvironment,
    ResolvesThis,
}

impl Use {
    fn of(opcode: u8, bytes: &[u8]) -> Self {
        /// What creates closures or inner environments, or looks at the running environment in some other way.
        const NEED_ENVIRONMENT: [OpCode; 20] = [
            OpCode::NewFunction,
            OpCode::NewFunctionWide,
            OpCode::NewClass,
            OpCode::CreateArguments,
            OpCode::CreateLexicalEnvironment,
            OpCode::CreatePrivateEnvironment,
            OpCode::EnterObjectEnvironment,
            OpCode::CallDirectEval,
            OpCode::CallDirectEvalWithArgumentArray,
            OpCode::Debugger,
            OpCode::DeleteVariable,
            OpCode::DynamicGetBinding,
            OpCode::DynamicGetCalleeAndThisFromEnvironment,
            OpCode::DynamicInitializeLexicalBinding,
            OpCode::DynamicSetLexicalBinding,
            OpCode::DynamicTypeofBinding,
            OpCode::GetResolvedBinding,
            OpCode::ResolveBinding,
            OpCode::SetResolvedBinding,
            OpCode::SetVariableBindingOfBlockFunction,
        ];
        let is_one_of = |opcodes: &[OpCode]| opcodes.iter().any(|&candidate| candidate as u8 == opcode);
        let coordinate = |at: usize| EnvironmentCoordinate {
            hops: u32::from(bytes[at]),
            index: u32::from(read_u16(bytes, at + 1)),
        };
        if is_one_of(&[
            OpCode::GetBinding,
            OpCode::GetInitializedBinding,
            OpCode::GetImmutableBinding,
        ]) {
            Self::Reads(coordinate(COORDINATE_OF_READ))
        } else if is_one_of(&[
            OpCode::InitializeLexicalBinding,
            OpCode::SetInitializedBinding,
            OpCode::SetLexicalBinding,
        ]) {
            Self::Writes {
                coordinate: coordinate(COORDINATE_OF_WRITE),
                is_checked: opcode == OpCode::SetLexicalBinding as u8,
            }
        } else if is_one_of(&NEED_ENVIRONMENT) {
            Self::Needs
        } else if opcode == OpCode::SetLexicalEnvironment as u8 {
            Self::Restores
        } else if opcode == OpCode::GetLexicalEnvironment as u8 {
            Self::Saves
        } else if opcode == OpCode::CreateVariableEnvironment as u8 {
            Self::CreatesVariableEnvironment
        } else if opcode == OpCode::ResolveThisBinding as u8 {
            Self::ResolvesThis
        } else {
            Self::None
        }
    }

    fn touches_environment(self) -> bool {
        matches!(
            self,
            Self::Needs | Self::Reads(_) | Self::Writes { .. } | Self::Restores
        )
    }
}

/// Which bindings have a value at some point, as bits.
#[derive(Clone, Copy, PartialEq)]
struct Values {
    /// Those that have one on every path.
    certain: u64,
    /// Those that got one on some path, other than the undefined that a `var` starts out with.
    written: u64,
}

impl Values {
    const UNREACHED: Self = Self {
        certain: !0,
        written: 0,
    };

    fn merge(&mut self, other: Self) -> bool {
        let merged = Self {
            certain: self.certain & other.certain,
            written: self.written | other.written,
        };
        let changed = merged != *self;
        *self = merged;
        changed
    }
}

struct Instruction {
    /// Where the instruction starts, with the WideNameIndices that belongs to it.
    start: u32,
    at: u32,
    end: u32,
    opcode: u8,
    environment_use: Use,
    falls_through: bool,
    /// The jump targets, as a range of `Code::targets`.
    targets: core::ops::Range<u32>,
    /// The first instruction of the handler for the exceptions of this one.
    handler: Option<u32>,
    is_reachable: bool,
    /// Whether this only runs with the environment in place.
    needs_environment: bool,
    /// Whether something at or after this uses the environment, if it was created.
    may_use_environment: bool,
    /// Whether the environment may have been created by the time this runs.
    may_have_created: bool,
    values: Values,
}

impl Instruction {
    fn has_environment(&self) -> bool {
        self.may_have_created && self.may_use_environment
    }
}

/// A binding of the function that an environment has if the function creates one.
struct Binding {
    name: Name,
    index: u32,
    /// Whether it is in the variable environment, and not in the one of the function.
    is_in_variable_environment: bool,
    local: Operand,
}

struct Code {
    instructions: Vec<Instruction>,
    targets: Vec<u32>,
    /// The instruction that creates an environment for the body, apart from the parameters.
    variable_environment: Option<usize>,
    /// How many bindings the environment of the function has. Those of the variable environment come after them.
    function_binding_count: u32,
    /// Whether scopes in the function have environments of their own.
    has_inner_environments: bool,
}

/// What comes before an instruction on the edges on which the environment comes or goes.
struct Transition {
    instruction: u32,
    values: Values,
    /// The label of the code, for the jumps that take such an edge.
    label: u32,
}

impl Code {
    /// How many environments the function has in place when the instruction at `index` runs, outside of any scope.
    fn environment_count(&self, index: usize) -> u32 {
        1 + u32::from(self.variable_environment.is_some_and(|creation| index > creation))
    }

    /// The bit of the binding at `coordinate` for the instruction at `index`, unless it is outside the function.
    fn own_binding(&self, index: usize, coordinate: EnvironmentCoordinate) -> Option<u32> {
        let count = self.environment_count(index);
        (coordinate.hops < count).then(|| {
            let is_in_variable_environment = count == 2 && coordinate.hops == 0;
            coordinate.index
                + if is_in_variable_environment {
                    self.function_binding_count
                } else {
                    0
                }
        })
    }

    fn uses_environment(&self, index: usize) -> bool {
        match self.instructions[index].environment_use {
            Use::Reads(coordinate) | Use::Writes { coordinate, .. } => {
                // NB: In a scope with an environment, hops count from that one.
                self.has_inner_environments || self.own_binding(index, coordinate).is_some()
            }
            environment_use => environment_use.touches_environment(),
        }
    }

    fn successors(&self, index: usize) -> impl Iterator<Item = usize> {
        let instruction = &self.instructions[index];
        let next = (instruction.falls_through && index + 1 < self.instructions.len()).then_some(index + 1);
        let targets = &self.targets[instruction.targets.start as usize..instruction.targets.end as usize];
        next.into_iter().chain(targets.iter().map(|&target| target as usize))
    }

    /// Finds what is reachable and which bindings have a value where, as long as there is no environment.
    fn find_values(&mut self, initial: Values) {
        self.instructions[0].is_reachable = true;
        self.instructions[0].values = initial;
        let mut changed = true;
        while changed {
            changed = false;
            for index in 0..self.instructions.len() {
                let instruction = &self.instructions[index];
                if !instruction.is_reachable {
                    continue;
                }
                let before = instruction.values;
                let after = self.values_after(index);
                let handler = instruction.handler;
                let mut flow = |code: &mut Self, target: usize, values: Values| {
                    let target = &mut code.instructions[target];
                    changed |= target.values.merge(values) | !target.is_reachable;
                    target.is_reachable = true;
                };
                if let Some(handler) = handler {
                    flow(self, handler as usize, before);
                    flow(self, handler as usize, after);
                }
                let successors: smallvec::SmallVec<[usize; 3]> = self.successors(index).collect();
                for successor in successors {
                    flow(self, successor, after);
                }
            }
        }
    }

    fn values_after(&self, index: usize) -> Values {
        let instruction = &self.instructions[index];
        let mut values = instruction.values;
        if let Use::Writes { coordinate, .. } = instruction.environment_use
            && let Some(bit) = self.own_binding(index, coordinate)
            && bit < u64::BITS
        {
            values.certain |= 1 << bit;
            values.written |= 1 << bit;
        }
        values
    }

    /// Finds where the environment has to be in place.
    fn place_environment(&mut self) {
        loop {
            let mut changed = true;
            while changed {
                changed = false;
                for index in 0..self.instructions.len() {
                    let instruction = &mut self.instructions[index];
                    if !instruction.is_reachable {
                        continue;
                    }
                    instruction.may_have_created |= instruction.needs_environment;
                    if !instruction.may_have_created {
                        continue;
                    }
                    let handler = instruction.handler.map(|handler| handler as usize);
                    let successors: smallvec::SmallVec<[usize; 3]> = self.successors(index).chain(handler).collect();
                    for successor in successors {
                        let successor = &mut self.instructions[successor];
                        changed |= !successor.may_have_created;
                        successor.may_have_created = true;
                    }
                }
            }
            let mut changed = true;
            while changed {
                changed = false;
                for index in (0..self.instructions.len()).rev() {
                    let instruction = &self.instructions[index];
                    if instruction.may_use_environment {
                        continue;
                    }
                    let handler = instruction.handler.map(|handler| handler as usize);
                    let may_use = instruction.needs_environment
                        || self.uses_environment(index)
                        || self
                            .successors(index)
                            .chain(handler)
                            .any(|successor| self.instructions[successor].may_use_environment);
                    self.instructions[index].may_use_environment = may_use;
                    changed |= may_use;
                }
            }

            // NB: Nothing can run on the way to a handler, so the environment has to be in place either for both the
            //     handler and all that it handles the exceptions of, or for neither.
            let mut is_settled = true;
            for index in 0..self.instructions.len() {
                let instruction = &self.instructions[index];
                let Some(handler) = instruction.handler.filter(|_| instruction.is_reachable) else {
                    continue;
                };
                let has_environment = instruction.has_environment();
                let handler = &mut self.instructions[handler as usize];
                if handler.has_environment() == has_environment {
                    continue;
                }
                is_settled = false;
                if has_environment {
                    handler.may_use_environment = true;
                } else {
                    self.instructions[index].needs_environment = true;
                }
            }
            if is_settled {
                return;
            }
        }
    }

    /// Whether some path through the function never has the environment in place.
    fn can_end_without_environment(&self) -> bool {
        let mut is_visited = vec![false; self.instructions.len()];
        let mut pending = vec![0];
        while let Some(index) = pending.pop() {
            let instruction = &self.instructions[index];
            if instruction.has_environment() || core::mem::replace(&mut is_visited[index], true) {
                continue;
            }
            if instruction.opcode == OpCode::Return as u8 || instruction.opcode == OpCode::End as u8 {
                return true;
            }
            pending.extend(self.successors(index));
            pending.extend(instruction.handler.map(|handler| handler as usize));
        }
        false
    }

    /// Whether anything that runs without the environment after the instruction at each index goes by the running one.
    fn uses_of_outer_environment(&self) -> Vec<bool> {
        let mut uses = vec![false; self.instructions.len()];
        let mut changed = true;
        while changed {
            changed = false;
            for index in (0..self.instructions.len()).rev() {
                if uses[index] || self.instructions[index].has_environment() {
                    continue;
                }
                let instruction = &self.instructions[index];
                uses[index] = instruction.environment_use.touches_environment()
                    || self
                        .successors(index)
                        .chain(instruction.handler.map(|handler| handler as usize))
                        .any(|successor| uses[successor]);
                changed |= uses[index];
            }
        }
        uses
    }

    /// The edges that need code for the environment to come or go, by the instruction they lead to.
    fn transitions(&self, mut next_label: u32) -> Vec<Transition> {
        let uses_of_outer = self.uses_of_outer_environment();
        let mut values: Vec<Option<Values>> = vec![None; self.instructions.len()];
        for index in 0..self.instructions.len() {
            let instruction = &self.instructions[index];
            if !instruction.is_reachable {
                continue;
            }
            for successor in self.successors(index) {
                let has_environment = self.instructions[successor].has_environment();
                if has_environment != instruction.has_environment() && (has_environment || uses_of_outer[successor]) {
                    values[successor]
                        .get_or_insert(Values::UNREACHED)
                        .merge(self.values_after(index));
                }
            }
        }
        values
            .into_iter()
            .enumerate()
            .filter_map(|(instruction, values)| {
                let values = values?;
                let label = next_label;
                next_label += 1;
                Some(Transition {
                    instruction: u32_from_usize(instruction),
                    values,
                    label,
                })
            })
            .collect()
    }
}

/// Where the environment of a function may exist that creates it itself.
#[derive(Default)]
pub struct LazyEnvironment {
    /// The first of the locals that hold the bindings as long as there is no environment, which come last.
    pub first_local: u32,
    /// The layout of the environment of the function, if it also has the this value.
    pub layout_with_this_value: Option<u32>,
    /// The environment of the variables, if that of the function only has the parameters.
    pub variable_environment: Option<VariableEnvironment>,
    /// The parts of the code, in order, that may run after the environment was created.
    pub ranges: Box<[(u32, u32)]>,
}

pub struct VariableEnvironment {
    /// The register that the code keeps it in.
    pub register: u32,
    /// The first of the locals that hold its bindings, which come after those of the parameters.
    pub first_local: u32,
    /// Where the code is done with the parameters.
    pub body_start: u32,
}

impl LazyEnvironment {
    /// Adapts this to code that got moved by `start_of`, with `temporaries` put before the registers that are not
    /// reserved.
    pub(super) fn relocate(&mut self, temporaries: u32, start_of: impl Fn(u32) -> u32) {
        for (start, end) in &mut self.ranges {
            *start = start_of(*start);
            *end = start_of(*end);
        }
        if let Some(variables) = &mut self.variable_environment {
            variables.register += temporaries;
            variables.body_start = start_of(variables.body_start);
        }
    }

    /// Whether the environment may exist when the instruction at `pc` runs.
    pub fn may_exist_at(&self, pc: u32) -> bool {
        let next = self.ranges.partition_point(|&(start, _)| start <= pc);
        next != 0 && pc < self.ranges[next - 1].1
    }
}

impl Generator<'_> {
    /// Lets the code create the environment of the function if some calls can do without it. Everything else about the
    /// code is done, other than assembling it.
    pub(in super::super) fn create_function_environment_lazily(&mut self) {
        if !self.context.scope.may_create_function_environment_lazily()
            || self.enclosing_function_kind != FunctionKind::Normal
            || self.builtin_abstract_operations_enabled
            || !self.has_path_without_closure()
        {
            return;
        }
        let Some(mut code) = self.decode_for_lazy_environment() else {
            return;
        };

        let function_layout = self.context.function_environment_layout.clone();
        let variable_layout = code.variable_environment.and_then(|creation| {
            let at = code.instructions[creation].at as usize + LAYOUT_OF_CREATE_VARIABLE_ENVIRONMENT;
            let layout = read_u32(&self.context.stream.current.bytes, at);
            self.context.environment_layouts[layout as usize].clone()
        });
        let count_of = |layout: &Option<Arc<EnvironmentLayout>>| {
            layout.as_ref().map_or(0, |layout| u32_from_usize(layout.names.len()))
        };
        let binding_count = count_of(&function_layout) + count_of(&variable_layout);
        if binding_count > u64::BITS {
            return;
        }
        code.function_binding_count = count_of(&function_layout);

        let flags = [&function_layout, &variable_layout]
            .into_iter()
            .flatten()
            .flat_map(|layout| layout.flags.iter().copied());
        let mut variables = 0u64;
        for (bit, flags) in flags.enumerate() {
            if flags & BINDING_FLAG_INITIALIZED_TO_UNDEFINED != 0 {
                variables |= 1 << bit;
            }
        }
        code.find_values(Values {
            certain: variables,
            written: 0,
        });
        for index in 0..code.instructions.len() {
            let instruction = &code.instructions[index];
            let has_value = |coordinate| {
                code.own_binding(index, coordinate)
                    .is_none_or(|bit| bit < u64::BITS && instruction.values.certain & (1 << bit) != 0)
            };
            // NB: A binding in its dead zone is up to the environment.
            let needs_environment = match instruction.environment_use {
                Use::Needs => true,
                Use::Reads(coordinate)
                | Use::Writes {
                    coordinate,
                    is_checked: true,
                } => !has_value(coordinate),
                _ => false,
            };
            code.instructions[index].needs_environment = needs_environment;
        }
        code.place_environment();
        if !code.can_end_without_environment() {
            return;
        }

        let transitions = code.transitions(u32_from_usize(self.context.stream.labels.len()));
        for transition in &transitions {
            let index = transition.instruction as usize;
            if !code.instructions[index].has_environment() {
                continue;
            }
            let count = if code.environment_count(index) == 2 {
                binding_count
            } else {
                code.function_binding_count
            };
            let existing = u64::MAX.checked_shr(u64::BITS - count).unwrap_or(0);
            // NB: Whether the dead zone of such a binding is over depends on the path.
            if transition.values.written & !transition.values.certain & existing != 0 {
                return;
            }
        }

        let first_local = self.context.scope.local_count();
        let Some(bindings) =
            self.locals_for_lazy_environment(&code, function_layout.as_deref(), variable_layout.as_deref())
        else {
            return;
        };
        self.rewrite_for_lazy_environment(&code, &transitions, &bindings, first_local, variables);
    }

    /// Whether the code branches before it gets to the first closure, which is quick to find out.
    fn has_path_without_closure(&self) -> bool {
        let bytes = &self.context.stream.current.bytes;
        let mut at = 0;
        while at < bytes.len() {
            if instruction_is_terminator_from_opcode(bytes[at]) {
                return true;
            }
            if matches!(Use::of(bytes[at], &bytes[at..]), Use::Needs) {
                return false;
            }
            at += instruction_length_from_bytes(bytes[at], bytes, at).expect("a valid instruction");
        }
        false
    }

    fn decode_for_lazy_environment(&self) -> Option<Code> {
        let stream = &self.context.stream;
        let bytes = &stream.current.bytes;
        let mut code = Code {
            instructions: Vec::new(),
            targets: Vec::new(),
            variable_environment: None,
            function_binding_count: 0,
            has_inner_environments: false,
        };
        let mut start = 0;
        while start < bytes.len() {
            let mut at = start;
            if bytes[at] == OpCode::WideNameIndices as u8 {
                at += instruction_length_from_bytes(bytes[at], bytes, at).expect("a valid instruction");
            }
            let end = at + instruction_length_from_bytes(bytes[at], bytes, at).expect("a valid instruction");
            let opcode = bytes[at];
            let environment_use = Use::of(opcode, &bytes[at..end]);
            let first_target = u32_from_usize(code.targets.len());
            visit_labels_from_bytes(bytes[at], bytes, at, &mut |label| {
                code.targets.push(stream.labels[label as usize]);
            });
            if opcode == OpCode::CreateVariableEnvironment as u8
                && code.variable_environment.replace(code.instructions.len()).is_some()
            {
                return None;
            }
            code.has_inner_environments |=
                opcode == OpCode::CreateLexicalEnvironment as u8 || opcode == OpCode::EnterObjectEnvironment as u8;
            code.instructions.push(Instruction {
                start: u32_from_usize(start),
                at: u32_from_usize(at),
                end: u32_from_usize(end),
                opcode,
                environment_use,
                falls_through: !instruction_is_terminator_from_opcode(bytes[at])
                    || [
                        OpCode::JumpTrue,
                        OpCode::JumpFalse,
                        OpCode::JumpTrueLoop,
                        OpCode::JumpFalseLoop,
                    ]
                    .iter()
                    .any(|&jump| jump as u8 == opcode),
                targets: first_target..u32_from_usize(code.targets.len()),
                handler: None,
                is_reachable: false,
                needs_environment: false,
                may_use_environment: false,
                may_have_created: false,
                values: Values::UNREACHED,
            });
            start = end;
        }

        let index_of = |instructions: &[Instruction], offset: u32| {
            instructions
                .binary_search_by_key(&offset, |instruction| instruction.start)
                .ok()
                .map(u32_from_usize)
        };
        for target in &mut code.targets {
            *target = index_of(&code.instructions, *target)?;
        }
        let changes = &stream.current.handler_changes;
        for (index, &(start, handler)) in changes.iter().enumerate() {
            let Some(handler) = handler else {
                continue;
            };
            let end = changes
                .get(index + 1)
                .map_or(u32_from_usize(bytes.len()), |change| change.0);
            if start == end {
                continue;
            }
            let handler = index_of(&code.instructions, stream.labels[handler.label.0 as usize])?;
            let first = code
                .instructions
                .partition_point(|instruction| instruction.start < start);
            for instruction in code.instructions[first..]
                .iter_mut()
                .take_while(|instruction| instruction.start < end)
            {
                instruction.handler = Some(handler);
            }
        }
        Some(code)
    }

    /// Gives every captured binding a local.
    fn locals_for_lazy_environment(
        &mut self,
        code: &Code,
        function_layout: Option<&EnvironmentLayout>,
        variable_layout: Option<&EnvironmentLayout>,
    ) -> Option<Vec<Binding>> {
        let captured = self.context.scope.captured_bindings_of_function();
        let tree = self.tree;
        let mut bindings = Vec::new();
        for (layout, is_in_variable_environment) in [(function_layout, false), (variable_layout, true)] {
            let Some(layout) = layout else {
                continue;
            };
            for (index, layout_name) in layout.names.iter().enumerate() {
                let name = captured
                    .iter()
                    .copied()
                    .find(|&name| self.context.names.fly_string_of(tree, name) == *layout_name)?;
                bindings.push(Binding {
                    name,
                    index: u32_from_usize(index),
                    is_in_variable_environment,
                    local: Operand::local(0),
                });
            }
        }
        debug_assert!(bindings.len() >= code.function_binding_count as usize);
        for binding in &mut bindings {
            binding.local = self.context.scope.add_local_of_captured_binding(binding.name);
        }
        Some(bindings)
    }

    fn rewrite_for_lazy_environment(
        &mut self,
        code: &Code,
        transitions: &[Transition],
        bindings: &[Binding],
        first_local: u32,
        variables: u64,
    ) {
        let undefined = self.context.constants.add_undefined();
        let this_value = self
            .context
            .scope
            .function_environment_binds_this()
            .then(|| Operand::register(Register::THIS_VALUE));
        let saved_environment = Operand::register(Register::SAVED_LEXICAL_ENVIRONMENT);
        let outer_environment = Operand::register(Register(self.context.stream.temporary_count));
        self.context.stream.temporary_count += 1;
        let layout = u32_from_usize(self.context.environment_layouts.len());
        let function_layout = self.context.function_environment_layout.take();
        self.context.environment_layouts.push(function_layout);

        let notes_names = !self.context.stream.current.binding_names.is_empty();
        let names_of_bindings: Vec<IdentifierTableIndex> = if notes_names {
            bindings
                .iter()
                .map(|binding| self.intern_identifier(binding.name))
                .collect()
        } else {
            Vec::new()
        };

        let old = core::mem::take(&mut self.context.stream.current);
        let mut operand_positions = old.operand_positions;
        operand_positions.sort_unstable_by_key(|position| position.offset);
        let mut label_positions = old.label_positions;
        label_positions.sort_unstable();
        let mut old_names = old.binding_names.into_iter();
        let (mut next_operand, mut next_label) = (0, 0);

        let variable_environment = code.variable_environment.map(|creation| {
            let at = code.instructions[creation].at;
            let position = at + u32_from_usize(DESTINATION_OF_CREATE_VARIABLE_ENVIRONMENT);
            let register = operand_at(&old.bytes, &operand_positions, position);
            let layout = read_u32(&old.bytes, at as usize + LAYOUT_OF_CREATE_VARIABLE_ENVIRONMENT);
            (register, layout)
        });
        let local_of = |index: usize, coordinate: EnvironmentCoordinate| {
            code.own_binding(index, coordinate)
                .map(|bit| bindings[bit as usize].local)
        };

        let mut new = Segment::default();
        let mut starts = Vec::with_capacity(code.instructions.len());
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        let mut transition_labels = Vec::with_capacity(transitions.len());
        let mut keeps_own_environments = false;
        let mut body_start = 0;
        let first_new_label = u32_from_usize(self.context.stream.labels.len());
        let mut next_transition = transitions.iter().peekable();
        for (index, instruction) in code.instructions.iter().enumerate() {
            let has_environment = instruction.has_environment();
            if let Some(transition) = next_transition.next_if(|transition| transition.instruction as usize == index) {
                // NB: What gets here with the environment as it has to be goes around the transition.
                let previous = index.checked_sub(1).map(|previous| &code.instructions[previous]);
                let goes_around = previous.is_some_and(|previous| {
                    previous.falls_through && previous.is_reachable && previous.has_environment() == has_environment
                });
                let after = Label(first_new_label + u32_from_usize(transitions.len() + transition_labels.len()));
                if goes_around {
                    self.put_into(&mut new, op::Jump { target: after });
                }
                debug_assert!(transition.label == first_new_label + u32_from_usize(transition_labels.len()));
                let start = u32_from_usize(new.bytes.len());
                if has_environment {
                    let value_feedback = self.cache_counts.value_feedback.min(UNCACHED_SITE);
                    self.cache_counts.value_feedback = value_feedback + 1;
                    self.put_into(
                        &mut new,
                        op::CreateFunctionEnvironment {
                            value_feedback,
                            dst: saved_environment,
                            outer: outer_environment,
                            this_value,
                            layout,
                        },
                    );
                    let initialize = |generator: &mut Self, new: &mut Segment, in_variable_environment: bool| {
                        for (bit, binding) in bindings.iter().enumerate() {
                            if binding.is_in_variable_environment != in_variable_environment
                                || transition.values.certain & (1 << bit) == 0
                            {
                                continue;
                            }
                            if notes_names {
                                new.binding_names.push(names_of_bindings[bit]);
                            }
                            generator.put_into(
                                new,
                                op::InitializeLexicalBinding {
                                    cache: EnvironmentCoordinate {
                                        hops: 0,
                                        index: binding.index,
                                    },
                                    src: binding.local,
                                },
                            );
                        }
                    };
                    initialize(self, &mut new, false);
                    if code.environment_count(index) == 2
                        && let Some((register, layout)) = variable_environment
                    {
                        self.put_into(
                            &mut new,
                            op::CreateLexicalEnvironment {
                                dst: register,
                                parent: saved_environment,
                                layout,
                            },
                        );
                        initialize(self, &mut new, true);
                    }
                } else {
                    self.put_into(
                        &mut new,
                        op::SetLexicalEnvironment {
                            environment: outer_environment,
                        },
                    );
                }
                transition_labels.push((start, u32_from_usize(new.bytes.len())));
            }

            let start = u32_from_usize(new.bytes.len());
            starts.push(start);
            let first_operand = next_operand;
            while operand_positions
                .get(next_operand)
                .is_some_and(|position| position.offset < instruction.end)
            {
                next_operand += 1;
            }
            let first_label = next_label;
            while label_positions
                .get(next_label)
                .is_some_and(|&position| position < instruction.end)
            {
                next_label += 1;
            }
            let has_name = matches!(instruction.environment_use, Use::Reads(_) | Use::Writes { .. })
                || instruction.opcode == OpCode::GetImport as u8;
            let name = if has_name { old_names.next() } else { None };
            keeps_own_environments |= instruction.opcode == OpCode::CreatePrivateEnvironment as u8;

            let operand =
                |offset: usize| operand_at(&old.bytes, &operand_positions, instruction.at + u32_from_usize(offset));
            let mut new_hops = None;
            let mut is_replaced = true;
            match instruction.environment_use {
                _ if !instruction.is_reachable => is_replaced = false,
                Use::Saves => {}
                Use::ResolvesThis if this_value.is_some() => {
                    // NB: The frame has the this value of a function whose calls get no environment.
                }
                Use::CreatesVariableEnvironment => {
                    body_start = start;
                    if has_environment && let Some((register, layout)) = variable_environment {
                        self.put_into(
                            &mut new,
                            op::CreateLexicalEnvironment {
                                dst: register,
                                parent: saved_environment,
                                layout,
                            },
                        );
                    }
                }
                // NB: No scope is open without the environment, so there is nothing to go back from.
                Use::Restores if !has_environment => {}
                Use::Reads(coordinate) if !has_environment => match local_of(index, coordinate) {
                    Some(local) => {
                        let dst = operand(DESTINATION_OF_READ);
                        self.put_into(&mut new, op::Mov { dst, src: local });
                    }
                    None => {
                        is_replaced = false;
                        new_hops = Some((COORDINATE_OF_READ, coordinate.hops - code.environment_count(index)));
                    }
                },
                Use::Writes { coordinate, .. } if !has_environment => match local_of(index, coordinate) {
                    Some(local) => {
                        let src = operand(SOURCE_OF_WRITE);
                        self.put_into(&mut new, op::Mov { dst: local, src });
                    }
                    None => {
                        is_replaced = false;
                        new_hops = Some((COORDINATE_OF_WRITE, coordinate.hops - code.environment_count(index)));
                    }
                },
                _ => is_replaced = false,
            }
            if !is_replaced {
                new.binding_names.extend(name);
                new.bytes
                    .extend_from_slice(&old.bytes[instruction.start as usize..instruction.end as usize]);
                let moved = |offset: u32| offset - instruction.start + start;
                if let Some((at, hops)) = new_hops {
                    new.bytes[moved(instruction.at) as usize + at] =
                        u8::try_from(hops).expect("fewer hops than before");
                }
                for position in &operand_positions[first_operand..next_operand] {
                    new.operand_positions.push(OperandPosition {
                        offset: moved(position.offset),
                        operand: position.operand,
                    });
                }
                for (&position, &target) in label_positions[first_label..next_label]
                    .iter()
                    .zip(&code.targets[instruction.targets.start as usize..instruction.targets.end as usize])
                {
                    let position = moved(position);
                    new.label_positions.push(position);
                    if code.instructions[target as usize].has_environment() != has_environment
                        && let Ok(transition) =
                            transitions.binary_search_by_key(&target, |transition| transition.instruction)
                    {
                        new.bytes[position as usize..position as usize + 4]
                            .copy_from_slice(&transitions[transition].label.to_ne_bytes());
                    }
                }
            }
            if index == 0 {
                for (bit, binding) in bindings.iter().enumerate() {
                    if variables & (1 << bit) != 0 {
                        self.put_into(
                            &mut new,
                            op::Mov {
                                dst: binding.local,
                                src: undefined,
                            },
                        );
                    }
                }
            }
            if instruction.may_have_created {
                let end = u32_from_usize(new.bytes.len());
                match ranges.last_mut() {
                    Some(last) if last.1 == start => last.1 = end,
                    _ => ranges.push((start, end)),
                }
            }
        }

        let old_end = u32_from_usize(old.bytes.len());
        let new_end = u32_from_usize(new.bytes.len());
        let start_of = |offset: u32| {
            if offset == old_end {
                return new_end;
            }
            let index = code
                .instructions
                .binary_search_by_key(&offset, |instruction| instruction.start)
                .expect("the offset of an instruction");
            starts[index]
        };
        let stream = &mut self.context.stream;
        for label in &mut stream.labels {
            // NB: A label in code that got cut off leads nowhere.
            if *label != UNBOUND && *label <= old_end {
                *label = start_of(*label);
            }
        }
        stream.labels.extend(transition_labels.iter().map(|&(start, _)| start));
        stream.labels.extend(transition_labels.iter().map(|&(_, after)| after));
        stream.label_is_referenced.resize(stream.labels.len(), true);

        new.strict_ranges = old.strict_ranges;
        for range in &mut new.strict_ranges {
            range.start_offset = start_of(range.start_offset);
            range.end_offset = start_of(range.end_offset);
        }
        for (offset, handler) in old.handler_changes {
            new.handler_changes.push((start_of(offset), handler));
        }
        // NB: No source stands for the transitions, so that the debugger doesn't stop there. What comes after one
        //     gets its own position again.
        let mut old_entries = old.source_entries.into_iter().peekable();
        let mut source_entries = Vec::new();
        let mut next_transition = transitions.iter().zip(&transition_labels).peekable();
        let mut source = None;
        for (index, instruction) in code.instructions.iter().enumerate() {
            while let Some((offset, entry)) = old_entries.next_if(|&(offset, _)| offset <= instruction.start) {
                source = Some(entry);
                source_entries.push((start_of(offset), entry));
            }
            if let Some((_, &(start, after))) =
                next_transition.next_if(|(transition, _)| transition.instruction as usize == index)
                && let Some(source) = source
            {
                // NB: Jumps that got removed leave their entries at the offset of what comes after them.
                while source_entries.pop_if(|&mut (offset, _)| offset == after).is_some() {}
                source_entries.push((start, SourceOffset::NONE));
                source_entries.push((after, source));
            }
        }
        source_entries.extend(old_entries.map(|(offset, entry)| (start_of(offset), entry)));
        for (offset, source) in source_entries {
            match new.source_entries.last_mut() {
                // NB: Nothing is left of the instructions that the last entry was for.
                Some(last) if last.0 == offset => last.1 = source,
                _ => new.source_entries.push((offset, source)),
            }
        }
        new.source_entries
            .dedup_by_key(|&mut (_, source): &mut (u32, SourceOffset)| source);
        new.dead = old.dead;
        stream.current = new;

        self.keeps_own_environments = keeps_own_environments;
        self.coerces_this |= this_value.is_some() && !self.strict;
        self.context.scope.lazy_environment = Some(LazyEnvironment {
            first_local,
            layout_with_this_value: this_value.map(|_| layout),
            variable_environment: variable_environment.map(|(register, _)| {
                debug_assert!(register.is_register() && register.index() >= Register::RESERVED_COUNT);
                VariableEnvironment {
                    register: register.index(),
                    first_local: first_local + code.function_binding_count,
                    body_start,
                }
            }),
            ranges: ranges.into(),
        });
    }

    fn put_into<I: op::TypedInstruction>(&mut self, segment: &mut Segment, instruction: I) {
        let context = &mut *self.context;
        let mut encoder = BlockEncoder::for_stream(
            &mut segment.bytes,
            &context.constants,
            &mut segment.operand_positions,
            &mut segment.label_positions,
            &mut context.stream.number_of_arguments,
            false,
        );
        instruction.encode(&mut encoder);
    }
}

/// The operand at `offset` of `bytes`, which is a register unless it is in `positions`.
fn operand_at(bytes: &[u8], positions: &[OperandPosition], offset: u32) -> Operand {
    match positions.binary_search_by_key(&offset, |position| position.offset) {
        Ok(index) => positions[index].operand,
        Err(_) => Operand::register(Register(bytes[offset as usize].into())),
    }
}
