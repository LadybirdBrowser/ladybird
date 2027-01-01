/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the registers of a paused function hold where it goes on, which its code says.
//!
//! Most registers hold ECMAScript values, but a few instructions leave a cell of the engine in one, such as an environment,
//! and later ones take it for what it is without a look. Compiled code also finds variables by counting environments. So a
//! frame from a file is only run if its code could have left it like that.

use core::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use foldhash::fast::RandomState;
use libjs_abi::{SuspendKind, register};

use super::code::is_same_layout;
use crate::bytecode::executable::Executable;
use crate::bytecode::instruction::{
    instruction_falls_through_from_opcode, instruction_length_from_bytes, visit_labels_from_bytes,
    visit_operands_from_bytes,
};
use crate::bytecode::{BytecodeOp, instruction_at, op};
use crate::gc::defer_gc::{DeferGc, Deferred};

/// What an instruction can leave in a register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Content {
    /// An ECMAScript language value, or none yet.
    Value,
    /// An environment, by its number among PausePoint::scopes.
    Environment(usize),
    /// The environment in which ResolveBinding found a binding, or null.
    ResolvedBinding,
    KeysOfForInLoop,
    DisposableResources,
    /// It depends on how the code got here. What comes next reads at most a value there.
    Unknown,
}

/// An environment by what makes it.
#[derive(Clone, Copy, Debug)]
pub enum Scope {
    /// The one that the function starts in.
    AtStart,
    Declarative {
        layout: u32,
        outer: usize,
    },
    With {
        outer: usize,
    },
}

/// Where a function is paused.
pub struct PausePoint {
    /// The registers and local variables that the function still reads before it writes them, by number.
    pub registers: Vec<(usize, Content)>,
    pub lexical_environment: Content,
    pub variable_environment: Content,
    pub scopes: Vec<Scope>,
}

struct Instruction {
    offset: u32,
    opcode: u8,
    reads: Vec<usize>,
    writes: Vec<usize>,
    /// The instructions that can run after this one, unless it throws.
    next: Vec<usize>,
    handler: Option<usize>,
}

#[derive(Clone, PartialEq)]
struct FrameContents {
    /// The registers that hold anything but a value.
    registers: BTreeMap<usize, Content>,
    lexical_environment: Content,
    variable_environment: Content,
}

type PlaceInCode = (*const Executable, u32, u8);
type KnownPausePoints = HashMap<PlaceInCode, Option<Rc<PausePoint>>, RandomState>;

/// The pause points that were looked for so far. Going through the code takes a while, and many functions can be paused
/// at the same one.
pub struct PausePoints<'a>(RefCell<Deferred<'a, KnownPausePoints>>);

impl<'a> PausePoints<'a> {
    pub fn new(defer_gc: &'a DeferGc<'_>) -> Self {
        Self(RefCell::new(defer_gc.cover(HashMap::default())))
    }

    /// Where the function goes on at the offset `continuation`, if its code pauses it there in this way.
    pub fn find(&self, executable: &Executable, continuation: u32, paused_by: SuspendKind) -> Option<Rc<PausePoint>> {
        let place = (core::ptr::from_ref(executable), continuation, paused_by as u8);
        let mut known = self.0.borrow_mut();
        let point = known
            .entry(place)
            .or_insert_with(|| find_pause_point(executable, continuation, paused_by).map(Rc::new));
        point.clone()
    }
}

fn find_pause_point(executable: &Executable, continuation: u32, paused_by: SuspendKind) -> Option<PausePoint> {
    let code = decode(executable);
    let place = |offset| {
        code.binary_search_by_key(&offset, |instruction| instruction.offset)
            .ok()
    };
    let at = place(continuation)?;
    let pausing_opcode = match paused_by {
        SuspendKind::Yield => op::Yield::OPCODE,
        SuspendKind::YieldIteratorResult => op::YieldIteratorResult::OPCODE,
        SuspendKind::Await => op::Await::OPCODE,
    };
    if code[at.checked_sub(1)?].opcode != pausing_opcode {
        return None;
    }
    let count = executable.registers_and_locals_count() as usize;
    let (mut contents, scopes) = contents_before_each(executable, &code);
    let has_its_cell = |(instruction, contents): (&Instruction, &Option<FrameContents>)| {
        let (Some(contents), Some(register)) = (contents, register_with_engine_cell(executable, instruction)) else {
            return true;
        };
        // NB: The others are constants.
        register >= count || !matches!(contents.content_of(register), Content::Value | Content::Unknown)
    };
    if !code.iter().zip(&contents).all(has_its_cell) {
        return None;
    }
    let contents = contents[at].take()?;
    let content_of = |register| (register, contents.content_of(register));
    let registers = registers_read_from(&code, at, count);
    Some(PausePoint {
        registers: registers.into_iter().map(content_of).collect(),
        lexical_environment: contents.lexical_environment,
        variable_environment: contents.variable_environment,
        scopes,
    })
}

fn decode(executable: &Executable) -> Vec<Instruction> {
    let bytes = executable.bytecode();
    let mut code = Vec::new();
    let mut offset = 0;
    while let Some(&opcode) = bytes.get(offset) {
        let (mut reads, mut writes) = (Vec::new(), Vec::new());
        visit_operands_from_bytes(opcode, bytes, offset, &mut |field, is_read, is_written, is_optional| {
            let slot = bytes[field];
            if is_optional && slot == u8::MAX {
                return;
            }
            if is_read {
                reads.push(usize::from(slot));
            }
            if is_written {
                writes.push(usize::from(slot));
            }
        });
        if opcode == op::MovWide::OPCODE {
            let instruction: &op::MovWide = instruction_at(executable, offset as u32);
            reads.push(instruction.src_slot as usize);
            writes.push(instruction.dst_slot as usize);
        }
        code.push(Instruction {
            offset: offset as u32,
            opcode,
            reads,
            writes,
            next: Vec::new(),
            handler: None,
        });
        offset += instruction_length_from_bytes(opcode, bytes, offset).expect("the code was compiled here");
    }
    let places: Vec<u32> = code.iter().map(|instruction| instruction.offset).collect();
    let place_of = |offset: u32| places.binary_search(&offset).expect("code leads to an instruction");
    for (place, instruction) in code.iter_mut().enumerate() {
        let (opcode, offset) = (instruction.opcode, instruction.offset);
        if instruction_falls_through_from_opcode(opcode) {
            instruction.next.push(place + 1);
        }
        visit_labels_from_bytes(opcode, bytes, offset as usize, &mut |target| {
            instruction.next.push(place_of(target));
        });
        let handler = executable.exception_handlers_for_offset(offset);
        instruction.handler = handler.map(|handler| place_of(handler.handler_offset));
    }
    code
}

/// Goes all ways through the code from an instruction on. Gives what is known before each instruction on them, where
/// `after` says what it is after one, and `merge` what it is where two ways meet.
fn follow<T: Clone + PartialEq>(
    code: &[Instruction],
    start: usize,
    known_at_start: T,
    mut after: impl FnMut(&Instruction, &T) -> T,
    merge: impl Fn(&T, &T) -> T,
) -> Vec<Option<T>> {
    let mut known_before = vec![None; code.len()];
    known_before[start] = Some(known_at_start);
    let mut waiting = vec![start];
    while let Some(place) = waiting.pop() {
        let (instruction, before) = (&code[place], known_before[place].clone());
        let before = before.expect("something is known about each instruction that waits");
        let after = after(instruction, &before);
        // NB: An instruction can throw before it wrote anything, and after.
        let next = instruction.next.iter().map(|&next| (next, &after));
        let handler = instruction.handler.into_iter();
        let handler = handler.flat_map(|handler| [(handler, &before), (handler, &after)]);
        for (next, known) in next.chain(handler) {
            let slot = &mut known_before[next];
            let merged = slot.as_ref().map_or_else(|| known.clone(), |other| merge(other, known));
            if slot.as_ref() != Some(&merged) {
                *slot = Some(merged);
                waiting.push(next);
            }
        }
    }
    known_before
}

/// The registers that the code from `start` on can read before it writes them.
fn registers_read_from(code: &[Instruction], start: usize, count: usize) -> Vec<usize> {
    let has_bit = |bits: &[u64], register: usize| bits[register / 64] >> (register % 64) & 1 != 0;
    let registers_not_written_yet = follow(
        code,
        start,
        vec![u64::MAX; count.div_ceil(64)],
        |instruction, before: &Vec<u64>| {
            let mut after = before.clone();
            for &register in instruction.writes.iter().filter(|&&register| register < count) {
                after[register / 64] &= !(1 << (register % 64));
            }
            after
        },
        |one, other| one.iter().zip(other).map(|(one, other)| one | other).collect(),
    );
    let mut is_read = vec![false; count];
    for (instruction, bits) in code.iter().zip(&registers_not_written_yet) {
        let Some(bits) = bits else { continue };
        let registers = instruction.reads.iter().filter(|&&register| register < count);
        for &register in registers.filter(|&&register| has_bit(bits, register)) {
            is_read[register] = true;
        }
    }
    // NB: Code reads the this value without naming its register. The others get new values as the function goes on.
    is_read[register::THIS_VALUE as usize] = true;
    for register in [register::ACCUMULATOR, register::EXCEPTION, register::RETURN_VALUE] {
        is_read[register as usize] = false;
    }
    (0..count).filter(|&register| is_read[register]).collect()
}

impl FrameContents {
    fn content_of(&self, register: usize) -> Content {
        self.registers.get(&register).copied().unwrap_or(Content::Value)
    }

    fn set(&mut self, register: usize, content: Content) {
        match content {
            Content::Value => self.registers.remove(&register),
            _ => self.registers.insert(register, content),
        };
    }

    fn merge(&self, other: &Self) -> Self {
        let merge = |one: Content, other: Content| if one == other { one } else { Content::Unknown };
        let registers = self.registers.keys().chain(other.registers.keys());
        let merged =
            registers.map(|&register| (register, merge(self.content_of(register), other.content_of(register))));
        Self {
            registers: merged.collect(),
            lexical_environment: merge(self.lexical_environment, other.lexical_environment),
            variable_environment: merge(self.variable_environment, other.variable_environment),
        }
    }
}

/// The register that an instruction takes a cell of the engine from, without a look at what is in it.
fn register_with_engine_cell(executable: &Executable, instruction: &Instruction) -> Option<usize> {
    macro_rules! operand_of {
        ($instruction:ident, $operand:ident) => {
            instruction_at::<op::$instruction>(executable, instruction.offset).$operand
        };
    }
    let operand = match instruction.opcode {
        op::SetLexicalEnvironment::OPCODE => operand_of!(SetLexicalEnvironment, environment),
        op::CreateLexicalEnvironment::OPCODE => operand_of!(CreateLexicalEnvironment, parent),
        op::NewClass::OPCODE => operand_of!(NewClass, class_environment).get()?,
        op::GetResolvedBinding::OPCODE => operand_of!(GetResolvedBinding, environment),
        op::SetResolvedBinding::OPCODE => operand_of!(SetResolvedBinding, environment),
        op::ObjectPropertyIteratorNext::OPCODE => operand_of!(ObjectPropertyIteratorNext, keys),
        op::AddDisposableResource::OPCODE => operand_of!(AddDisposableResource, stack),
        op::DisposeResources::OPCODE => operand_of!(DisposeResources, stack),
        op::AsyncDisposeResourcesStep::OPCODE => operand_of!(AsyncDisposeResourcesStep, stack),
        _ => return None,
    };
    Some(operand.index())
}

/// What the code from its start on has left in the frame before each instruction that it comes to.
fn contents_before_each(executable: &Executable, code: &[Instruction]) -> (Vec<Option<FrameContents>>, Vec<Scope>) {
    let mut scopes = vec![Scope::AtStart];
    let contents_at_start = FrameContents {
        registers: BTreeMap::new(),
        lexical_environment: Content::Environment(0),
        variable_environment: Content::Environment(0),
    };
    let contents = follow(
        code,
        0,
        contents_at_start,
        |instruction, before| {
            let mut after = before.clone();
            let read = || before.content_of(instruction.reads[0]);
            let mut enter = |outer: Content, scope: &dyn Fn(usize) -> Scope| {
                after.lexical_environment = match outer {
                    Content::Environment(outer) => number_of_scope(executable, &mut scopes, scope(outer)),
                    _ => Content::Unknown,
                };
                after.lexical_environment
            };
            let written = match instruction.opcode {
                op::Mov::OPCODE | op::MovWide::OPCODE => read(),
                op::GetLexicalEnvironment::OPCODE => before.lexical_environment,
                op::SetLexicalEnvironment::OPCODE => {
                    after.lexical_environment = read();
                    Content::Value
                }
                op::CreateLexicalEnvironment::OPCODE => {
                    let op::CreateLexicalEnvironment { layout, .. } = *instruction_at(executable, instruction.offset);
                    enter(read(), &|outer| Scope::Declarative { layout, outer })
                }
                op::CreateVariableEnvironment::OPCODE => {
                    let op::CreateVariableEnvironment { layout, .. } = *instruction_at(executable, instruction.offset);
                    let made = enter(before.lexical_environment, &|outer| Scope::Declarative {
                        layout,
                        outer,
                    });
                    after.variable_environment = made;
                    made
                }
                op::EnterObjectEnvironment::OPCODE => enter(before.lexical_environment, &|outer| Scope::With { outer }),
                op::ResolveBinding::OPCODE => Content::ResolvedBinding,
                op::GetObjectPropertyIterator::OPCODE => Content::KeysOfForInLoop,
                op::NewDisposableResourceStack::OPCODE => Content::DisposableResources,
                _ => Content::Value,
            };
            for (index, &register) in instruction.writes.iter().enumerate() {
                // NB: Only the first is anything else, where there are several.
                after.set(register, if index == 0 { written } else { Content::Value });
            }
            after
        },
        FrameContents::merge,
    );
    (contents, scopes)
}

/// A loop makes the environment of its head again for each iteration, with another instruction. So environments are the
/// same if they have the same layout and are in the same one.
fn number_of_scope(executable: &Executable, scopes: &mut Vec<Scope>, scope: Scope) -> Content {
    let layout = |number| executable.environment_shape(number).map(|shape| shape.storage.clone());
    let is_same = |other: &Scope| match (*other, scope) {
        (Scope::AtStart, Scope::AtStart) => true,
        (Scope::With { outer }, Scope::With { outer: other }) => outer == other,
        (
            Scope::Declarative { layout: number, outer },
            Scope::Declarative {
                layout: new,
                outer: outer_of_new,
            },
        ) => {
            outer == outer_of_new
                && (number == new
                    || match (layout(number), layout(new)) {
                        (Some(layout), Some(other)) => is_same_layout(&layout, &other),
                        (layout, other) => layout.is_none() && other.is_none(),
                    })
        }
        _ => false,
    };
    let number = scopes.iter().position(is_same).unwrap_or_else(|| {
        scopes.push(scope);
        scopes.len() - 1
    });
    Content::Environment(number)
}
