/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The emission core of the bytecode generator: one byte stream, jump labels, and registers with stack discipline.
//!
//! The sweep walks code in evaluation order and calls the functions here, one per thing that it comes across. The core
//! keeps a stack of what was evaluated so far. Locals, arguments and constants stay on it as operands and are never
//! copied to read them, and a temporary is the next free register, which goes back when whatever consumes the value
//! is done with it. There are no handles and nothing has to run when a value dies.
//!
//! A local that sits on the stack can be overwritten before it gets consumed, as in `x + (x = 1)`. Locals are never
//! captured, so that only a write in the code being generated can do that: a write takes a copy for what holds the local
//! on the stack right before it happens. A copy made in one arm of a branch would not happen in the other arm, so
//! before a branch inside an expression the locals on the stack that both arms need get copied.

pub(crate) mod lazy_environment;

use lazy_environment::LazyEnvironment;

use crate::ast::BinaryOp;
use crate::ast::DeclarationKind;
use crate::ast::LogicalOp;
use crate::ast::Name;
use crate::ast::UnaryOp;
use crate::ast::UpdateOp;
use crate::bytecode::constant_fold::constant_to_boolean;
use crate::bytecode::constant_fold::try_constant_fold_binary;
use crate::bytecode::constant_fold::try_constant_fold_unary;
use crate::bytecode::dump_options::should_dump_bytecode;
use crate::bytecode::executable_data::ConstantValue;
use crate::bytecode::executable_data::ExceptionHandler;
use crate::bytecode::executable_data::StrictRange;
use crate::bytecode::instruction::OpCode;
use crate::bytecode::instruction::instruction_length_from_bytes;
use crate::bytecode::instruction::typed as op;
use crate::bytecode::instruction::typed::TypedInstruction;
use crate::bytecode::instruction::visit_operands_from_bytes;
use crate::bytecode::operand::*;
use crate::bytecode::source_map::SourceOffset;
use crate::bytecode::source_map::SourceOffsetEntry;
use crate::bytecode::source_map::encode_source_map;
use crate::layout::shape::MAX_TRANSITIONS_BEFORE_CONVERTING_TO_DICTIONARY;
use crate::regexp_flags::RegExpFlags;
use crate::slice_block::SliceBlock;
use crate::slice_block::SliceBlockBuilder;
use crate::u32_from_usize;
use crate::utf16::Utf16View;
use crate::utf16::utf16_formatted;

use libjs_abi::ArgumentsKind;
use libjs_parser::columns::result_use;

use super::bindings::*;
use super::builtins::BuiltinOperation;
use super::context::Generator;
use super::emitter::AssembledBytecode;
use super::emitter::BlockEncoder;
use super::emitter::FIRST_WIDE_SLOT;
use super::emitter::FrameLayout;
use super::emitter::OperandPosition;
use super::generators::RESUME_VALUE;
use super::generators::emit_dispose_resources;
use super::generators::generate_await_of_value;
use super::generators::generate_yield_of_value;
use super::members::*;
use super::names::NameClass;
use super::nodes::Property;
use super::operators::emit_binary_op;
use super::scope::CodeScope;
use super::scope::Identifier;

const UNBOUND: u32 = u32::MAX;

/// What an evaluated expression is, for whatever consumes it.
#[derive(Clone, Copy, Debug)]
pub enum ValKind {
    Value(Operand),
    NegatedTest(Operand),
    Callee {
        callee: Operand,
        this_value: Operand,
    },
    /// An object literal that is getting the plain properties at its start.
    ObjectLiteral {
        object: Operand,
        shape_cache: u32,
        /// Where its keys start in `Stream::object_literal_keys`.
        first_key: u32,
        properties_left: u32,
    },
    ArrayList {
        array: Operand,
        position: SourceOffset,
    },
    Target(Target),
    /// `this`, on its way to being what a property of `super` gets looked up for.
    SuperThis,
    BuiltinCallee(BuiltinOperation),
    /// The iterator of a builtin's `for (const value of IterateDirect(iterator))`.
    DirectIterator(Operand),
    /// `arguments`, about to be the base of `arguments.length` or `arguments[key]`.
    FrameArguments(ArgumentsKind),
}

#[derive(Clone, Copy, Debug)]
pub enum Target {
    Local {
        local: Operand,
        is_const: bool,
        known_initialized: bool,
        /// The name of the binding, if this write of a declaration gives it its first value.
        initializes: Option<Name>,
    },
    /// A global or a binding of an environment.
    Name {
        name: Name,
        kind: NameTargetKind,
    },
    Property {
        base: Operand,
        key: PropertyKey,
    },
    Super {
        base: Operand,
        key: PropertyKey,
    },
    Private {
        base: Operand,
        name: Name,
    },
    /// Not something that can be written, for which the code has already thrown.
    Invalid(Operand),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NameTargetKind {
    Global,
    ResolvedGlobal { exists: Operand, cache: u32 },
    Resolved { environment: Operand },
    Lexical { known_initialized: bool },
    Declaration,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ResultUse {
    Value,
    Return,
    Discard,
    Test,
}

/// What writes the binding of an identifier, which determines when to resolve it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TargetBinding {
    /// Code that can make one runs in between, as for `x = value`.
    MightAppear,
    /// It is read first, which resolves it, as for `x += value`.
    Read,
    /// It is declared, as for `var x = value`. In strict mode code, a global that was already a configurable property
    /// of the global object can be missing all the same, and must not be written if the value makes it appear.
    Declared,
    Initialize,
}

impl TargetBinding {
    fn of_declaration(kind: DeclarationKind) -> Self {
        if kind == DeclarationKind::Var {
            Self::Declared
        } else {
            Self::Initialize
        }
    }
}

/// An entry of the stack of evaluated expressions.
#[derive(Clone, Copy)]
pub struct Val {
    pub kind: ValKind,
    /// The first register that is free again once this is consumed.
    pub first_temporary: u32,
    /// The first register above the copies that this and everything below it on the stack hold.
    copies_end: u32,
}

impl Val {
    #[inline(always)]
    fn operand(&self) -> Operand {
        match self.kind {
            ValKind::Value(operand)
            | ValKind::DirectIterator(operand)
            | ValKind::Callee { callee: operand, .. }
            | ValKind::ObjectLiteral { object: operand, .. }
            | ValKind::ArrayList { array: operand, .. } => operand,
            ValKind::NegatedTest(_)
            | ValKind::Target(_)
            | ValKind::SuperThis
            | ValKind::BuiltinCallee(_)
            | ValKind::FrameArguments(_) => {
                unreachable!("this is no value")
            }
        }
    }

    /// Leaves out the local that a target writes.
    #[inline(always)]
    fn for_each_read_operand(&mut self, mut visit: impl FnMut(&mut Operand)) {
        match &mut self.kind {
            ValKind::Value(operand)
            | ValKind::NegatedTest(operand)
            | ValKind::DirectIterator(operand)
            | ValKind::ObjectLiteral { object: operand, .. }
            | ValKind::ArrayList { array: operand, .. } => visit(operand),
            ValKind::Callee { callee, this_value } => {
                visit(callee);
                visit(this_value);
            }
            ValKind::Target(target) => target.for_each_read_operand(visit),
            ValKind::SuperThis | ValKind::BuiltinCallee(_) | ValKind::FrameArguments(_) => {}
        }
    }
}

impl Target {
    #[inline(always)]
    fn for_each_read_operand(&mut self, mut visit: impl FnMut(&mut Operand)) {
        match self {
            Self::Local { .. } => {}
            Self::Name { kind, .. } => match kind {
                NameTargetKind::ResolvedGlobal { exists: operand, .. }
                | NameTargetKind::Resolved { environment: operand } => visit(operand),
                NameTargetKind::Global | NameTargetKind::Lexical { .. } | NameTargetKind::Declaration => {}
            },
            Self::Property { base, key } | Self::Super { base, key } => {
                visit(base);
                if let PropertyKey::Computed(key) = key {
                    visit(key);
                }
            }
            Self::Private { base, .. } => visit(base),
            Self::Invalid(operand) => visit(operand),
        }
    }

    #[inline(always)]
    fn writable_local(&self) -> Option<Operand> {
        match *self {
            Self::Local {
                local, is_const: false, ..
            } => Some(local),
            _ => None,
        }
    }
}

/// A jump whose target is the next thing emitted can go away again.
#[derive(Clone, Copy)]
struct LastJump {
    start: u32,
    end: u32,
    target: Label,
    label_position_count: u32,
}

/// A comparison that a conditional jump can make itself.
#[derive(Clone, Copy)]
struct Comparison {
    operator: BinaryOp,
    arith_feedback: u16,
    lhs: Operand,
    rhs: Operand,
    source_offset: SourceOffset,
}

/// A comparison that was just emitted, in case it turns out to feed a conditional jump.
#[derive(Clone, Copy)]
struct LastComparison {
    start: u32,
    end: u32,
    operand_position_count: u32,
    dst: Operand,
    comparison: Comparison,
}

impl Stream {
    #[inline(always)]
    fn copies_end(&self) -> u32 {
        self.values.last().map_or(0, |value| value.copies_end)
    }

    /// Rewrites a function with more frame slots than operands can name: what reads or writes one of the others
    /// goes through a low temporary and a `MovWide`, and instructions are in their final form afterwards.
    /// The temporaries come right after the reserved registers, and everything else moves up to make room.
    fn spill_wide_slots(
        &mut self,
        frame: FrameLayout,
        new_constant_indices: &[u32],
        lazy_environment: Option<&mut LazyEnvironment>,
    ) -> FrameLayout {
        let code = &mut self.current;
        let mut bytes = core::mem::take(&mut code.bytes);
        let mut noted = core::mem::take(&mut code.operand_positions);
        noted.sort_unstable_by_key(|position| position.offset);
        let (instructions, fields) = spilled_instructions(&bytes, &noted, frame, new_constant_indices);
        let fields_of = |instruction: &SpilledInstruction| &fields[instruction.fields.clone()];

        // NB: More temporaries push more slots out of reach, which can take more temporaries. This ends, because an
        //     instruction has a limited number of operands.
        let mut temporaries = 0;
        loop {
            let needed = instructions
                .iter()
                .filter(|instruction| !instruction.is_move(&bytes))
                .map(|instruction| {
                    let wide = fields_of(instruction)
                        .iter()
                        .filter(|field| field.slot_with_temporaries(temporaries) >= FIRST_WIDE_SLOT);
                    u32_from_usize(wide.count())
                })
                .max()
                .unwrap_or(0);
            if needed <= temporaries {
                break;
            }
            temporaries = needed;
        }

        let mut result = Vec::with_capacity(bytes.len() + bytes.len() / 4);
        let mut edits: Vec<SpillEdit> = Vec::new();
        let mut writes_after = Vec::new();
        for instruction in &instructions {
            let (at, length, fields) = (instruction.at, instruction.length, fields_of(instruction));
            let before = u32_from_usize(result.len()) - at;
            let copy;
            let slot_of = |field: &SpilledField| field.slot_with_temporaries(temporaries);
            // NB: MovWide can name both slots directly, without a temporary on either side of the move.
            if instruction.is_move(&bytes) && fields.iter().any(|field| slot_of(field) >= FIRST_WIDE_SLOT) {
                copy = before;
                put_wide_move(&mut result, slot_of(&fields[0]), slot_of(&fields[1]));
            } else {
                let mut next_temporary = Register::RESERVED_COUNT;
                for field in fields {
                    let slot = slot_of(field);
                    if slot < FIRST_WIDE_SLOT {
                        write_slot(&mut bytes, field.at, slot);
                        continue;
                    }
                    let temporary = next_temporary;
                    next_temporary += 1;
                    if field.reads {
                        put_wide_move(&mut result, temporary, slot);
                    }
                    if field.writes {
                        writes_after.push((slot, temporary));
                    }
                    write_slot(&mut bytes, field.at, temporary);
                }
                copy = u32_from_usize(result.len()) - at;
                result.extend_from_slice(&bytes[at as usize..(at + length) as usize]);
                for (slot, temporary) in writes_after.drain(..) {
                    put_wide_move(&mut result, slot, temporary);
                }
            }
            let after = u32_from_usize(result.len()) - (at + length);
            if after != before {
                edits.push(SpillEdit {
                    at,
                    length,
                    before,
                    copy,
                    after,
                });
            }
        }

        // NB: Only instructions that grew are in `edits`: the others moved with the one before them.
        let edit_of = |offset: u32| edits[..edits.partition_point(|edit| edit.at <= offset)].last();
        let start_of = |offset: u32| match edit_of(offset) {
            Some(edit) if edit.at == offset => offset + edit.before,
            Some(edit) => offset + edit.after,
            None => offset,
        };
        for position in &mut code.label_positions {
            let offset = *position;
            *position = match edit_of(offset) {
                Some(edit) if offset < edit.at + edit.length => offset + edit.copy,
                Some(edit) => offset + edit.after,
                None => offset,
            };
        }
        for label in &mut self.labels {
            if *label != UNBOUND {
                *label = start_of(*label);
            }
        }
        for change in &mut code.handler_changes {
            change.0 = start_of(change.0);
        }
        // NB: The source entries are in order, so the edit of each one is at or after the edit of the one before.
        let mut next_edit = 0;
        for (offset, _) in &mut code.source_entries {
            while edits.get(next_edit).is_some_and(|edit| edit.at <= *offset) {
                next_edit += 1;
            }
            *offset = match next_edit.checked_sub(1).map(|index| &edits[index]) {
                Some(edit) if edit.at == *offset => *offset + edit.before,
                Some(edit) => *offset + edit.after,
                None => *offset,
            };
        }
        for range in &mut code.strict_ranges {
            range.start_offset = start_of(range.start_offset);
            range.end_offset = start_of(range.end_offset);
        }
        if let Some(lazy_environment) = lazy_environment {
            lazy_environment.relocate(temporaries, start_of);
        }
        code.bytes = result;
        FrameLayout {
            register_count: frame.register_count + temporaries,
            ..frame
        }
    }
}

/// An operand of an instruction that `Stream::spill_wide_slots` is rewriting.
struct SpilledField {
    at: u32,
    reads: bool,
    writes: bool,
    slot: u32,
}

impl SpilledField {
    fn slot_with_temporaries(&self, temporaries: u32) -> u32 {
        if self.slot < Register::RESERVED_COUNT {
            self.slot
        } else {
            self.slot + temporaries
        }
    }
}

/// An instruction that grew, and how far the code moved.
struct SpillEdit {
    at: u32,
    length: u32,
    /// How far the instruction before it moved, which is where the moves of this one start.
    before: u32,
    /// How far the instruction itself moved.
    copy: u32,
    /// How far what comes after it moved.
    after: u32,
}

/// An instruction that `Stream::spill_wide_slots` is rewriting, with the range of its operands in the list of them.
struct SpilledInstruction {
    at: u32,
    length: u32,
    fields: core::ops::Range<usize>,
}

impl SpilledInstruction {
    fn is_move(&self, bytes: &[u8]) -> bool {
        bytes[self.at as usize] == OpCode::Mov as u8
    }
}

/// The instructions of `bytes`, and the operands of all of them.
fn spilled_instructions(
    bytes: &[u8],
    noted: &[OperandPosition],
    frame: FrameLayout,
    new_constant_indices: &[u32],
) -> (Vec<SpilledInstruction>, Vec<SpilledField>) {
    let mut instructions = Vec::new();
    let mut fields = Vec::new();
    let mut next_noted = 0;
    let mut at = 0;
    let mut wide_name_indices_at = None;
    while at < bytes.len() {
        let opcode = bytes[at];
        let length = instruction_length_from_bytes(opcode, bytes, at).expect("a valid instruction");
        // NB: The moves go around the WideNameIndices of an instruction too, which has to stay right before it.
        if opcode == OpCode::WideNameIndices as u8 {
            wide_name_indices_at = Some(at);
            at += length;
            continue;
        }
        let first_field = fields.len();
        visit_operands_from_bytes(opcode, bytes, at, &mut |field_at, reads, writes, optional| {
            let field_at = u32_from_usize(field_at);
            while noted.get(next_noted).is_some_and(|position| position.offset < field_at) {
                next_noted += 1;
            }
            let slot = match noted.get(next_noted).filter(|position| position.offset == field_at) {
                Some(position) => frame.slot_of(position.operand, new_constant_indices),
                None => {
                    let slot = read_slot(bytes, field_at);
                    if optional && slot == FIRST_WIDE_SLOT {
                        return;
                    }
                    slot
                }
            };
            fields.push(SpilledField {
                at: field_at,
                reads,
                writes,
                slot,
            });
        });
        let start = wide_name_indices_at.take().unwrap_or(at);
        instructions.push(SpilledInstruction {
            at: u32_from_usize(start),
            length: u32_from_usize(at + length - start),
            fields: first_field..fields.len(),
        });
        at += length;
    }
    (instructions, fields)
}

fn read_slot(bytes: &[u8], at: u32) -> u32 {
    u32::from(bytes[at as usize])
}

fn write_slot(bytes: &mut [u8], at: u32, slot: u32) {
    bytes[at as usize] = u8::try_from(slot).expect("an operand holds this slot");
}

fn put_wide_move(bytes: &mut Vec<u8>, dst_slot: u32, src_slot: u32) {
    bytes.push(OpCode::MovWide as u8);
    bytes.extend_from_slice(&dst_slot.to_ne_bytes());
    bytes.extend_from_slice(&src_slot.to_ne_bytes());
}

#[cfg(not(test))]
const _: () = {
    use crate::bytecode::op::MovWide;
    assert!(core::mem::offset_of!(MovWide, dst_slot) == 1);
    assert!(core::mem::offset_of!(MovWide, src_slot) == 5);
    assert!(size_of::<MovWide>() == 9);
};

fn shift_labels(labels: &mut [u32], distance: usize) {
    for label in labels {
        if *label != UNBOUND {
            *label += u32_from_usize(distance);
        }
    }
}

impl Segment {
    fn append(&mut self, other: &Self) {
        let start = u32_from_usize(self.bytes.len());
        self.bytes.extend_from_slice(&other.bytes);
        self.operand_positions
            .extend(other.operand_positions.iter().map(|position| OperandPosition {
                offset: position.offset + start,
                ..*position
            }));
        self.label_positions
            .extend(other.label_positions.iter().map(|position| position + start));
        self.strict_ranges
            .extend(other.strict_ranges.iter().map(|range| range.shifted(start)));
        self.source_entries.extend(
            other
                .source_entries
                .iter()
                .map(|&(offset, source)| (offset + start, source)),
        );
        self.binding_names.extend_from_slice(&other.binding_names);
        self.handler_changes.extend(
            other
                .handler_changes
                .iter()
                .map(|&(offset, handler)| (offset + start, handler)),
        );
    }

    /// The end of the segment was cut off, and what comes next must not count as part of a strict range.
    fn clamp_last_strict_range(&mut self) {
        let end_offset = u32_from_usize(self.bytes.len());
        if let Some(range) = self.strict_ranges.last_mut() {
            range.end_offset = range.end_offset.min(end_offset);
        }
    }
}

/// Where strict code began, and what the code around it is.
pub(super) struct StrictCode {
    was_strict: bool,
    start_offset: u32,
}

/// The destination of the instruction that was just emitted, in case it can write straight to where the value goes.
#[derive(Clone, Copy)]
struct LastDestination {
    end: u32,
    position: u32,
    dst: Operand,
}

/// Where an exception goes from the code that is being emitted.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Handler {
    pub(super) label: Label,
    /// Whether this is a `catch` clause, and not a way through a `finally`.
    pub(super) catches: bool,
}

/// The registers that are in use at some point of the code, to go back to.
#[derive(Clone, Copy)]
pub(super) struct HeldRegisters {
    first_temporary: u32,
    next_temporary: u32,
}

/// The way out of the code being emitted for a `break`, a `continue` or a `return`.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Exit {
    /// Goes to `target`, with `depth` entries of the control stack left.
    Jump {
        depth: u32,
        target: Label,
    },
    Return,
}

/// How control reaches a `finally` clause or the disposal of a scope's resources.
pub(super) struct Finally {
    completion_type: Operand,
    completion_value: Operand,
    body: Label,
    handler_label: Label,
    outer_handler: Option<Handler>,
    entry_environment: Operand,
    has_normal_completion: bool,
    /// The exits that went through the clause, which go on from there. Their completion types follow the fixed ones.
    exits: Vec<Exit>,
}

/// An iterator that has to get closed if control leaves the code that uses it.
#[derive(Clone, Copy)]
pub(super) struct OpenIterator {
    pub(super) object: Operand,
    pub(super) next: Operand,
    /// Where exceptions go from closing the iterator.
    pub(super) outer_handler: Option<Handler>,
    /// Whether this is the iterator of `for await`, whose `return` method gets awaited.
    pub(super) is_async: bool,
}

/// The private environment of a class, while its elements are being evaluated.
#[derive(Clone, Copy)]
pub(super) struct ClassPrivateEnvironment {
    /// Where exceptions go until the class is done, if the function has a handler for them.
    pub(super) handler: Option<Handler>,
    /// Where exceptions went before the private environment.
    pub(super) outer_handler: Option<Handler>,
}

/// The environment of a scope, while its code is running.
#[derive(Clone, Copy)]
pub(super) struct ScopeEnvironment {
    pub(super) register: Operand,
    pub(super) parent: Operand,
    pub(super) held: HeldRegisters,
}

/// Code that is emitted on its own, whose offsets count from its start until `Stream::join_segments()`.
#[derive(Default)]
pub(super) struct Segment {
    bytes: Vec<u8>,
    operand_positions: Vec<OperandPosition>,
    label_positions: Vec<u32>,
    /// Where a class body makes the code strict in a function that is not.
    strict_ranges: Vec<StrictRange>,
    /// (offset of the first instruction from there on, where in the source that came from)
    source_entries: Vec<(u32, SourceOffset)>,
    last_source_offset: Option<SourceOffset>,
    /// See `ExecutableData::binding_names()`.
    binding_names: Vec<IdentifierTableIndex>,
    /// Where the handler changes, in order.
    handler_changes: Vec<(u32, Option<Handler>)>,
    last_destination: Option<LastDestination>,
    last_jump: Option<LastJump>,
    last_comparison: Option<LastComparison>,
    dead: bool,
}

impl Segment {
    fn clear(&mut self) {
        self.bytes.clear();
        self.operand_positions.clear();
        self.strict_ranges.clear();
        self.label_positions.clear();
        self.source_entries.clear();
        self.last_source_offset = None;
        self.binding_names.clear();
        self.handler_changes.clear();
        self.last_destination = None;
        self.last_jump = None;
        self.last_comparison = None;
        self.dead = false;
    }
}

/// Only a do-while loop needs a separate head on the control stack. A while loop
/// continues at its head, and the other loops emit their own back edge.
#[derive(Clone, Copy)]
pub(super) enum LoopKind {
    Ordinary,
    DoWhile { head: Label },
    ForOf(OpenIterator),
}

#[derive(Clone, Copy)]
pub(super) enum FinalizerKind {
    Finally,
    Disposal(Disposal),
}

/// The resources of `using` and `await using` declarations in this scope.
#[derive(Clone, Copy)]
pub(super) struct Disposal {
    stack: Operand,
    held: HeldRegisters,
    kind: DisposableResourceKind,
}

#[derive(Clone, Copy)]
enum BranchResult {
    Value(Operand),
    Return,
    Discard,
    Test,
}

/// A logical or conditional expression. The pending branch leads to the alternative or the end.
#[derive(Clone, Copy)]
pub(super) struct BranchExpression {
    result: BranchResult,
    pending: Label,
    first_temporary: u32,
    /// The operator, once the expression is complete and what comes next takes over its branches.
    shared: Option<LogicalOp>,
}

fn negated_logical_operator(operator: LogicalOp) -> LogicalOp {
    match operator {
        LogicalOp::And => LogicalOp::Or,
        LogicalOp::Or => LogicalOp::And,
        LogicalOp::NullishCoalescing => unreachable!("a nullish test does not decide truthiness"),
    }
}

/// The test of a loop, with the branches of a logical expression that it took over.
pub(super) struct Test {
    value: Operand,
    negated: bool,
    shared: Option<(LogicalOp, Label)>,
}

/// What is going on around the code being emitted, innermost last.
#[derive(Clone, Copy)]
pub(super) enum Control {
    BranchExpression(BranchExpression),
    If {
        pending: Label,
    },
    Loop {
        continue_label: Label,
        break_label: Label,
        kind: LoopKind,
    },
    Block {
        environment: Option<ScopeEnvironment>,
    },
    /// `&&=`, `||=` or `??=`, whose value goes to `dst`.
    LogicalAssignment {
        dst: Operand,
        end_label: Label,
    },
    /// An optional chain, whose value goes to `dst` unless the chain ends early.
    Chain {
        dst: Operand,
        short_circuit: Label,
        first_temporary: u32,
    },
    Switch {
        break_label: Label,
    },
    Labeled {
        name: Name,
        break_label: Label,
    },
    Finalizer(FinalizerKind),
    ArrayPattern {
        iterator: OpenIterator,
        /// A pattern may have exhausted its iterator before an exit, unlike a for-of loop body.
        done: Operand,
    },
    /// Everything that leaves goes back to the private environment around a class.
    PrivateEnvironment(ClassPrivateEnvironment),
}

/// The state of a compile, which keeps its memory for the next one on the thread.
#[derive(Default)]
pub struct Stream {
    current: Segment,
    /// What comes before everything else, for code that finds out as it goes what has to happen at the start.
    head: Segment,
    /// The code of the parameters, once `current` is the code of a body that is apart from them.
    parameters: Segment,
    /// What comes at the start of such a body.
    body_head: Segment,
    /// The first label of such a body.
    first_body_label: Option<usize>,
    labels: Vec<u32>,
    label_is_referenced: Vec<bool>,
    number_of_arguments: u32,
    /// The index of the rest parameter, if it is a name that lives in its argument slot.
    pub(super) rest_parameter: Option<u32>,
    /// How many CallWithRestArguments instructions there are.
    calls_with_rest_arguments: u32,
    /// Whether a jump goes back to code that came before it, which can run that code again.
    has_backward_jump: bool,
    /// How many loops the code about to come up is in.
    pub(super) loop_depth: u32,
    values: Vec<Val>,
    controls: Vec<Control>,
    first_temporary: u32,
    next_temporary: u32,
    temporary_count: u32,
    has_resolved_this: bool,
    /// Whether `this` got resolved in code that everything else comes after.
    has_resolved_this_for_good: bool,
    has_left_entry: bool,
    /// The operands of a call or an array literal being put together.
    operands: Vec<Operand>,
    /// The keys of the object literals being put together, in the order of their offsets.
    object_literal_keys: Vec<PropertyKeyTableIndex>,
    /// Reused by copy_from_stack().
    spare_local_copies: Vec<(Operand, Operand)>,
    handler: Option<Handler>,
    /// One per active `Control::Finalizer`, innermost last.
    finallies: Vec<Finally>,
    /// What an anonymous function about to come up takes as its name, which nothing in its rows says.
    pub(super) pending_function_name: Option<IdentifierTableIndex>,
    /// Where the value of the last statement goes, in code that has one.
    completion: Option<Operand>,
    /// The computed key that the next anonymous class gets as its name.
    pub(super) pending_computed_class_name: Option<Operand>,
}

impl Stream {
    pub(super) fn bytecode_capacity(&self) -> usize {
        [&self.current, &self.head, &self.parameters, &self.body_head]
            .map(|segment| segment.bytes.capacity())
            .iter()
            .sum()
    }

    pub(super) fn clear(&mut self) {
        self.current.clear();
        self.head.clear();
        self.parameters.clear();
        self.body_head.clear();
        self.first_body_label = None;
        self.labels.clear();
        self.label_is_referenced.clear();
        self.number_of_arguments = 0;
        self.rest_parameter = None;
        self.calls_with_rest_arguments = 0;
        self.has_backward_jump = false;
        self.loop_depth = 0;
        self.values.clear();
        self.controls.clear();
        self.object_literal_keys.clear();
        self.has_resolved_this = false;
        self.has_resolved_this_for_good = false;
        self.has_left_entry = false;
        self.handler = None;
        self.finallies.clear();
        self.pending_function_name = None;
        self.pending_computed_class_name = None;
        self.completion = None;
    }

    /// Puts all segments after each other, so that offsets count from the start of the code.
    fn join_segments(&mut self) {
        // NB: Only the labels of the parameters and the body get relocated.
        debug_assert!(self.head.label_positions.is_empty() && self.body_head.label_positions.is_empty());
        let mut body_labels = 0;
        if let Some(first_body_label) = self.first_body_label {
            shift_labels(&mut self.labels[..first_body_label], self.head.bytes.len());
            self.head.append(&self.parameters);
            self.head.append(&self.body_head);
            body_labels = first_body_label;
        }
        shift_labels(&mut self.labels[body_labels..], self.head.bytes.len());
        self.head.append(&self.current);
        std::mem::swap(&mut self.current, &mut self.head);
    }

    #[inline(always)]
    fn note_control_flow(&mut self) {
        self.has_left_entry = true;
        self.has_resolved_this = self.has_resolved_this_for_good;
    }

    fn begin_block(&mut self) {
        self.current.last_jump = None;
        self.current.last_comparison = None;
        self.current.last_destination = None;
        self.note_control_flow();
    }
}

impl Generator<'_> {
    // --- Emitting ---

    /// Sends what gets emitted to the head, until `end_head()`.
    pub(super) fn begin_head(&mut self) {
        let stream = &mut self.context.stream;
        std::mem::swap(&mut stream.current, &mut stream.head);
    }

    pub(super) fn end_head(&mut self) {
        self.begin_head();
    }

    /// Emits what has to happen at the start of the code of the body.
    pub(super) fn in_head(&mut self, emit: impl FnOnce(&mut Self)) {
        let stream = &mut self.context.stream;
        if stream.first_body_label.is_none() {
            self.in_function_head(emit);
            return;
        }
        std::mem::swap(&mut stream.current, &mut stream.body_head);
        let saved_source_offset = self.current_source_offset;
        emit(self);
        self.current_source_offset = saved_source_offset;
        let stream = &mut self.context.stream;
        std::mem::swap(&mut stream.current, &mut stream.body_head);
    }

    /// Emits what has to happen at the start of the function, before any parameter.
    pub(super) fn in_function_head(&mut self, emit: impl FnOnce(&mut Self)) {
        self.begin_head();
        let saved_source_offset = self.current_source_offset;
        emit(self);
        self.current_source_offset = saved_source_offset;
        self.end_head();
    }

    /// A class body starts, which is strict code even in a function that is not.
    pub(super) fn begin_strict_code(&mut self) -> StrictCode {
        StrictCode {
            was_strict: std::mem::replace(&mut self.strict, true),
            start_offset: u32_from_usize(self.context.stream.current.bytes.len()),
        }
    }

    pub(super) fn end_strict_code(&mut self, code: StrictCode) {
        self.strict = code.was_strict;
        let segment = &mut self.context.stream.current;
        let end_offset = u32_from_usize(segment.bytes.len());
        if !code.was_strict && code.start_offset != end_offset {
            segment.strict_ranges.push(StrictRange {
                start_offset: code.start_offset,
                end_offset,
            });
        }
    }

    /// The code of the parameters ended here, and from now on `in_head()` is about what comes right after that.
    pub(super) fn begin_body_head(&mut self) {
        let stream = &mut self.context.stream;
        std::mem::swap(&mut stream.current, &mut stream.parameters);
        stream.current.dead = stream.parameters.dead;
        stream.first_body_label = Some(stream.labels.len());
    }

    /// The registers that the code before the temporaries uses stay out of the way of the temporaries.
    pub(super) fn begin_stream_temporaries(&mut self) {
        let first_temporary = Register::RESERVED_COUNT;
        let stream = &mut self.context.stream;
        stream.first_temporary = first_temporary;
        stream.next_temporary = first_temporary;
        stream.temporary_count = first_temporary;
    }

    #[inline(always)]
    pub(super) fn is_stream_dead(&self) -> bool {
        self.context.stream.current.dead
    }

    #[inline(always)]
    fn encode_into_stream<I: TypedInstruction>(&mut self, instruction: I) -> Option<OperandPosition> {
        if self.is_stream_dead() {
            return None;
        }
        let context = &mut *self.context;
        let stream = &mut context.stream;
        let mut is_back_edge = false;
        instruction.for_each_label(|label| {
            stream.label_is_referenced[label.0 as usize] = true;
            is_back_edge |= stream.labels[label.0 as usize] != UNBOUND;
            stream.note_control_flow();
        });
        stream.has_backward_jump |= is_back_edge;
        let segment = &mut stream.current;
        if segment.last_source_offset != Some(self.current_source_offset) {
            segment.last_source_offset = Some(self.current_source_offset);
            segment
                .source_entries
                .push((u32_from_usize(segment.bytes.len()), self.current_source_offset));
        }
        let mut encoder = BlockEncoder::for_stream(
            &mut segment.bytes,
            &context.constants,
            &mut segment.operand_positions,
            &mut segment.label_positions,
            &mut stream.number_of_arguments,
            is_back_edge,
        );
        instruction.encode(&mut encoder);
        if !I::CAN_FALL_THROUGH {
            segment.dead = true;
        }
        encoder.destination
    }

    /// Notes the name of the binding of the instruction about to be emitted, for the dump of the bytecode.
    pub(super) fn note_binding_name(&mut self, identifier: IdentifierTableIndex) {
        if should_dump_bytecode() && !self.is_stream_dead() {
            self.context.stream.current.binding_names.push(identifier);
        }
    }

    /// Emits an instruction.
    #[inline(always)]
    pub(super) fn put<I: TypedInstruction>(&mut self, instruction: I) {
        self.encode_into_stream(instruction);
    }

    /// Emits an instruction with a destination that the next thing to happen may redirect.
    #[inline(always)]
    pub(super) fn put_with_destination(&mut self, instruction: impl op::WithDestination) {
        let destination = self.encode_into_stream(instruction);
        let segment = &mut self.context.stream.current;
        segment.last_destination = destination.map(|destination| LastDestination {
            end: u32_from_usize(segment.bytes.len()),
            position: destination.offset,
            dst: destination.operand,
        });
    }

    // --- Temporaries and the stack of values ---

    #[inline(always)]
    pub fn temporary(&mut self) -> Operand {
        let stream = &mut self.context.stream;
        let register = stream.next_temporary;
        stream.next_temporary += 1;
        stream.temporary_count = stream.temporary_count.max(stream.next_temporary);
        Operand::register(Register(register))
    }

    #[inline(always)]
    pub(super) fn release_temporaries_from(&mut self, first_temporary: u32) {
        let stream = &mut self.context.stream;
        stream.next_temporary = first_temporary.max(stream.first_temporary).max(stream.copies_end());
    }

    #[inline(always)]
    pub(super) fn next_temporary(&self) -> u32 {
        self.context.stream.next_temporary
    }

    /// Gets ready for registers that outlive the statements of a construct, until `release_held_registers()`.
    pub(super) fn hold_registers(&self) -> HeldRegisters {
        let stream = &self.context.stream;
        HeldRegisters {
            first_temporary: stream.first_temporary,
            next_temporary: stream.next_temporary,
        }
    }

    /// Allocates a register that stays held until its owner's checkpoint is released.
    /// Rust variable scope does not release it; use temporary() for short-lived expression scratch.
    pub(super) fn held_register(&mut self) -> Operand {
        let register = self.temporary();
        let stream = &mut self.context.stream;
        stream.first_temporary = stream.next_temporary;
        register
    }

    pub(super) fn release_held_registers(&mut self, held: HeldRegisters) {
        let stream = &mut self.context.stream;
        stream.first_temporary = held.first_temporary;
        // NB: A value below the held registers on the stack may have got a copy above them, and it outlives them.
        stream.next_temporary = held.next_temporary.max(stream.copies_end());
    }

    // --- Exception handlers ---

    #[inline(always)]
    pub(super) fn handler(&self) -> Option<Handler> {
        self.context.stream.handler
    }

    /// Sends the exceptions of what gets emitted from here on to `handler`.
    pub(super) fn set_handler(&mut self, handler: Option<Handler>) {
        let stream = &mut self.context.stream;
        stream.handler = handler;
        let offset = u32_from_usize(stream.current.bytes.len());
        match stream.current.handler_changes.last_mut() {
            Some(last) if last.0 == offset => last.1 = handler,
            _ => stream.current.handler_changes.push((offset, handler)),
        }
        // NB: The offset has to stay where it is, and whatever is in the handler's range may never run.
        stream.begin_block();
    }

    /// Binds a label that something gets to, whatever comes before it: an exception, say.
    pub(super) fn bind_reachable_label(&mut self, label: Label) {
        let stream = &mut self.context.stream;
        stream.label_is_referenced[label.0 as usize] = true;
        self.bind_label(label);
    }

    // --- What is going on around the code ---

    #[inline(always)]
    pub(super) fn push_control(&mut self, control: Control) {
        self.context.stream.controls.push(control);
    }

    #[inline(always)]
    pub(super) fn pop_control(&mut self) -> Option<Control> {
        self.context.stream.controls.pop()
    }

    /// Takes control out of whatever is going on around the code.
    pub(super) fn emit_exit(&mut self, exit: Exit, mut value: Operand) {
        // NB: Code that can't be reached has no exit for a `finally` clause around it to dispatch to.
        if self.is_stream_dead() {
            return;
        }
        let handler = self.handler();
        let stop = match exit {
            Exit::Jump { depth, .. } => depth as usize,
            Exit::Return => 0,
        };
        let mut index = self.context.stream.controls.len();
        while index > stop {
            index -= 1;
            match self.context.stream.controls[index] {
                Control::Block {
                    environment: Some(environment),
                } => {
                    // Leaving the enclosing block next restores its parent directly.
                    let outer = self.context.stream.controls[stop..index].last();
                    if !matches!(outer, Some(Control::Block { environment: Some(_) })) {
                        self.restore_lexical_environment(environment.parent);
                    }
                }
                Control::ArrayPattern { iterator, done } => self.close_iterator_on_exit(iterator, Some(done)),
                Control::Loop {
                    kind: LoopKind::ForOf(iterator),
                    ..
                } => {
                    // NB: Awaiting the iterator's return method overwrites the resume value.
                    if iterator.is_async && value == RESUME_VALUE {
                        value = self.temporary();
                        self.emit_mov(value, RESUME_VALUE);
                    }
                    self.close_iterator_on_exit(iterator, None);
                }
                Control::PrivateEnvironment(private_environment) => {
                    if self.handler() != private_environment.outer_handler {
                        self.set_handler(private_environment.outer_handler);
                    }
                    self.put(op::LeavePrivateEnvironment {});
                }
                Control::Finalizer(_) => {
                    self.exit_through_finally(exit, value);
                    if self.handler() != handler {
                        self.set_handler(handler);
                    }
                    return;
                }
                _ => {}
            }
        }
        match exit {
            Exit::Jump { target, .. } => self.jump(target),
            Exit::Return => self.put(op::Return { value }),
        }
        if self.handler() != handler {
            self.set_handler(handler);
        }
    }

    fn exit_through_finally(&mut self, exit: Exit, value: Operand) {
        let finally = self.context.stream.finallies.last_mut().expect("an active finally");
        let position = finally
            .exits
            .iter()
            .position(|&known| known == exit)
            .unwrap_or_else(|| {
                finally.exits.push(exit);
                finally.exits.len() - 1
            });
        let (completion_type, completion_value, body) =
            (finally.completion_type, finally.completion_value, finally.body);
        if exit == Exit::Return {
            self.move_value_to(completion_value, value);
        }
        let kind = self.context.constants.add_i32(finally_exit_kind(position));
        self.emit_mov(completion_type, kind);
        self.jump(body);
    }

    /// Collects exits from the protected code and returns the handler for exceptions from it.
    pub(super) fn begin_finally(&mut self, kind: FinalizerKind) -> Handler {
        let completion_type = self.held_register();
        let completion_value = self.held_register();
        let body = self.new_label();
        let handler_label = self.new_label();
        let outer_handler = self.handler();
        let entry_environment = self.current_lexical_environment();
        self.push_control(Control::Finalizer(kind));
        self.context.stream.finallies.push(Finally {
            completion_type,
            completion_value,
            body,
            handler_label,
            outer_handler,
            entry_environment,
            has_normal_completion: false,
            exits: Vec::new(),
        });
        Handler {
            label: handler_label,
            catches: false,
        }
    }

    /// The protected code completed normally. Run the finalizer with a normal completion.
    pub(super) fn leave_finally_part(&mut self) {
        if self.is_stream_dead() {
            return;
        }
        let finally = self.context.stream.finallies.last_mut().expect("an active finally");
        finally.has_normal_completion = true;
        let (completion_type, body) = (finally.completion_type, finally.body);
        let normal = self.context.constants.add_i32(FINALLY_NORMAL);
        self.emit_mov(completion_type, normal);
        self.jump(body);
    }

    /// Joins normal and abrupt exits at the start of the finalizer.
    pub(super) fn begin_finally_body(&mut self) -> Finally {
        self.leave_finally_part();
        // NB: An exit from the finalizer itself goes through the next outer finalizer.
        let Some(Control::Finalizer(_)) = self.pop_control() else {
            unreachable!("the protected code ends at its finalizer")
        };
        let finally = self.context.stream.finallies.pop().expect("an active finally");
        self.set_handler(finally.outer_handler);
        self.bind_reachable_label(finally.handler_label);
        let value_feedback = self.next_value_feedback();
        self.put(op::Catch {
            value_feedback,
            dst: finally.completion_value,
        });
        self.restore_lexical_environment(finally.entry_environment);
        let throw = self.context.constants.add_i32(FINALLY_THROW);
        self.emit_mov(finally.completion_type, throw);
        self.bind_label(finally.body);
        finally
    }

    /// Goes on from the end of a `finally` clause with whatever got to it. `may_be_throw` is false where a throw has
    /// already gone to the exception handler, so the completion is one of the others.
    pub(super) fn finally_dispatch(&mut self, finally: Finally, end_label: Label, may_be_throw: bool) {
        if self.is_stream_dead() {
            return;
        }
        let (completion_type, completion_value) = (finally.completion_type, finally.completion_value);
        let normal = finally.has_normal_completion.then_some((FINALLY_NORMAL, None));
        let exits = finally.exits.into_iter().enumerate().map(|(position, exit)| {
            let kind = finally_exit_kind(position);
            (kind, Some(exit))
        });
        let mut arms = normal.into_iter().chain(exits);
        // NB: Without a throw, the last completion is whichever is left, so it needs no comparison.
        let last = if may_be_throw { None } else { arms.next_back() };

        for (kind, exit) in arms {
            let target = if exit.is_some() { self.new_label() } else { end_label };
            let next = self.new_label();
            let kind = self.context.constants.add_i32(kind);
            self.emit_comparison_jump(BinaryOp::StrictlyEquals, completion_type, kind, target, next);
            if let Some(exit) = exit {
                self.bind_label(target);
                self.emit_exit(exit, completion_value);
            }
            self.bind_label(next);
        }
        match last {
            Some((_, Some(exit))) => self.emit_exit(exit, completion_value),
            Some((_, None)) => self.jump(end_label),
            None => self.put(op::Throw { src: completion_value }),
        }
    }

    fn current_disposal(&mut self) -> Option<&mut Disposal> {
        match self.context.stream.controls.last_mut()? {
            Control::Finalizer(FinalizerKind::Disposal(disposal)) => Some(disposal),
            _ => None,
        }
    }

    /// Start a disposal scope at its first resource. Any `await using` makes the whole scope asynchronous.
    pub(super) fn begin_disposal(&mut self, kind: DisposableResourceKind) {
        if let Some(disposal) = self.current_disposal() {
            if kind == DisposableResourceKind::AsyncDispose {
                disposal.kind = kind;
            }
            return;
        }
        let held = self.hold_registers();
        let stack = self.held_register();
        self.put(op::NewDisposableResourceStack { dst: stack });
        let handler = self.begin_finally(FinalizerKind::Disposal(Disposal { stack, held, kind }));
        self.set_handler(Some(handler));
    }

    /// Adds `value` to the resources of the code around.
    pub(super) fn add_disposable_resource(&mut self, value: Operand, hint: DisposableResourceKind) {
        let stack = self
            .current_disposal()
            .expect("a resource comes after begin_disposal()")
            .stack;
        self.put(op::AddDisposableResource {
            stack,
            value,
            hint: hint as u32,
        });
    }

    /// The code that a declaration is directly in ended, which disposes of its resources if it has any.
    pub(super) fn end_disposal(&mut self) {
        let Some(Disposal { stack, held, kind }) = self.current_disposal().copied() else {
            return;
        };
        let finally = self.begin_finally_body();
        // NB: What disposing takes is dead by the time the pending exit runs, which can need registers of its own.
        let disposal_registers = self.hold_registers();
        emit_dispose_resources(self, kind, stack, finally.completion_type, finally.completion_value);
        self.release_held_registers(disposal_registers);
        let end_label = self.new_label();
        // NB: Disposing of the resources throws a pending throw itself, and only goes on once it is done.
        self.finally_dispatch(finally, end_label, false);
        self.bind_label(end_label);
        self.release_held_registers(held);
    }

    /// Calls the `return` method of an async iterator and awaits what that gives, if it has one, and returns what it gave.
    pub(super) fn put_async_iterator_return(&mut self, iterator: OpenIterator, after_return: Label) -> Operand {
        let method = self.held_register();
        let call = self.new_label();
        self.put_get_method(method, iterator.object, utf16!("return").into(), after_return, call);
        self.bind_label(call);
        let result = self.held_register();
        self.put_call(result, method, iterator.object, &[]);
        generate_await_of_value(self, result)
    }

    /// Reads the method `name` of `object` into `dst` and jumps by whether there is one.
    pub(super) fn put_get_method(
        &mut self,
        dst: Operand,
        object: Operand,
        name: Utf16View<'_>,
        if_undefined: Label,
        if_defined: Label,
    ) {
        let property = self.intern_property_key_text(name);
        let cache = self.next_property_lookup_cache();
        self.put(op::GetMethod {
            dst,
            object,
            property,
            cache,
        });
        self.put(op::JumpUndefined {
            condition: dst,
            true_target: if_undefined,
            false_target: if_defined,
        });
    }

    /// Calls `callee` with `arguments` and puts the result in `dst`.
    pub(super) fn put_call(&mut self, dst: Operand, callee: Operand, this_value: Operand, arguments: &[Operand]) {
        let call_feedback = self.next_call_feedback();
        self.put_with_destination(op::Call {
            call_feedback,
            dst,
            callee,
            this_value,
            arguments,
        });
    }

    fn close_iterator_on_exit(&mut self, iterator: OpenIterator, done: Option<Operand>) {
        self.set_handler(iterator.outer_handler);
        let after_close = self.new_label();
        self.put_iterator_close(iterator, done, after_close);
        self.bind_label(after_close);
    }

    /// Closes `iterator` for a normal completion, and goes on at `after`.
    pub(super) fn put_iterator_close(&mut self, iterator: OpenIterator, done: Option<Operand>, after: Label) {
        if iterator.is_async {
            let held = self.hold_registers();
            let result = self.put_async_iterator_return(iterator, after);
            self.put(op::ThrowIfNotObject { src: result });
            self.release_held_registers(held);
            self.jump(after);
            return;
        }
        if let Some(done) = done {
            self.put(op::JumpTrue {
                condition: done,
                target: after,
            });
        }
        let cache = self.next_property_lookup_cache();
        self.put(op::IteratorClose {
            iterator_object: iterator.object,
            iterator_next: iterator.next,
            exception: None,
            cache,
        });
        self.jump(after);
    }

    /// Makes room for `count` more values, which are about to come.
    pub(super) fn reserve_values(&mut self, count: usize) {
        self.context.stream.values.reserve(count);
    }

    #[inline(always)]
    pub(super) fn push_value(&mut self, operand: Operand, first_temporary: u32) {
        self.push(ValKind::Value(operand), first_temporary);
    }

    #[inline(always)]
    fn push(&mut self, kind: ValKind, first_temporary: u32) {
        let stream = &mut self.context.stream;
        let copies_end = stream.copies_end();
        stream.values.push(Val {
            kind,
            first_temporary,
            copies_end,
        });
    }

    /// Releases the operands' temporaries and uses the first available register for the result.
    #[inline(always)]
    fn push_result(&mut self, first_temporary: u32, emit: impl FnOnce(&mut Self, Operand)) {
        self.release_temporaries_from(first_temporary);
        let dst = self.temporary();
        emit(self, dst);
        self.push_value(dst, first_temporary);
    }

    /// Like `push_result()`, but allows a subsequent move to redirect the instruction's destination.
    #[inline(always)]
    fn push_result_of<I: op::WithDestination>(&mut self, first_temporary: u32, instruction: impl FnOnce(Operand) -> I) {
        self.push_result(first_temporary, |generator, dst| {
            generator.put_with_destination(instruction(dst));
        });
    }

    #[inline(always)]
    pub(super) fn pop_value(&mut self) -> Val {
        self.context.stream.values.pop().expect("something was evaluated")
    }

    #[inline(always)]
    pub(super) fn pop_target(&mut self) -> (Target, u32) {
        let value = self.pop_value();
        let ValKind::Target(target) = value.kind else {
            unreachable!("this is no target")
        };
        (target, value.first_temporary)
    }

    /// The operand of the value on the stack that a consumer takes as is.
    #[inline(always)]
    pub(super) fn pop_operand(&mut self) -> (Operand, u32) {
        let value = self.pop_value();
        if let ValKind::FrameArguments(kind) = value.kind {
            return (self.create_arguments_for_frame(kind), value.first_temporary);
        }
        (value.operand(), value.first_temporary)
    }

    /// An arguments object of `kind` for a use of `arguments` that the frame does not answer for, which the parser rules
    /// out.
    #[cold]
    fn create_arguments_for_frame(&mut self, kind: ArgumentsKind) -> Operand {
        debug_assert!(false, "the frame only answers for arguments.length and arguments[key]");
        // FIXME: A mapped arguments object would alias parameters that are not in the environment here, so one is made
        //        only without parameters, and an unmapped one, with a throwing `callee`, otherwise.
        let kind = if kind == ArgumentsKind::Mapped && self.context.scope.has_no_simple_parameters() {
            ArgumentsKind::Mapped
        } else {
            ArgumentsKind::Unmapped
        };
        let dst = self.temporary();
        self.put(op::CreateArguments {
            dst: Some(dst),
            kind: kind as u8,
        });
        dst
    }

    /// `arguments`, which the frame answers for as an arguments object of `kind` would.
    pub(super) fn value_of_arguments_from_frame(&mut self, kind: ArgumentsKind) {
        self.push(ValKind::FrameArguments(kind), self.next_temporary());
    }

    /// Takes a copy of `local` for everything on the stack that holds it, right before something writes it.
    #[inline(always)]
    fn before_write_to_local(&mut self, local: Operand) {
        if !self.context.stream.values.is_empty() {
            self.copy_from_stack(0, |_, operand| operand == local);
        }
    }

    /// Copies each operand that `needs_copy` below the top `exempt_count` values on the stack.
    fn copy_from_stack(&mut self, exempt_count: usize, needs_copy: impl Fn(&CodeScope, Operand) -> bool) {
        let mut copies = core::mem::take(&mut self.context.stream.spare_local_copies);
        copies.clear();
        let value_count = self.context.stream.values.len();
        for index in 0..value_count {
            let mut value = self.context.stream.values[index];
            if index + exempt_count < value_count {
                value.for_each_read_operand(|operand| {
                    if needs_copy(&self.context.scope, *operand) {
                        *operand = self.copy_once(*operand, &mut copies);
                    }
                });
            }
            if !copies.is_empty() {
                value.copies_end = self.next_temporary();
            }
            self.context.stream.values[index] = value;
        }
        self.context.stream.spare_local_copies = copies;
    }

    fn copy_once(&mut self, operand: Operand, copies: &mut Vec<(Operand, Operand)>) -> Operand {
        if let Some(&(_, copy)) = copies.iter().find(|&&(local, _)| local == operand) {
            return copy;
        }
        let copy = self.temporary();
        self.emit_mov(copy, operand);
        copies.push((operand, copy));
        copy
    }

    /// Whatever is about to happen happens in only some of the ways through the code, so copies have to come first.
    pub(super) fn copy_locals_on_stack(&mut self) {
        self.copy_locals_below(0);
    }

    fn copy_locals_below(&mut self, exempt_count: usize) {
        self.copy_from_stack(exempt_count, CodeScope::may_be_overwritten);
    }

    /// Makes `dst` hold `value`, which is either in a temporary that the last instruction wrote or takes a move.
    pub(super) fn move_value_to(&mut self, dst: Operand, value: Operand) {
        if dst == value {
            return;
        }
        let stream = &mut self.context.stream;
        // NB: A handler sees a local as it was if the instruction throws, so that it cannot write the local itself.
        if let Some(last) = stream.current.last_destination
            && last.dst == value
            && last.dst.is_register()
            && last.end as usize == stream.current.bytes.len()
            && (stream.handler.is_none() || dst.is_register())
        {
            let position = last.position as usize;
            stream.current.bytes[position] = dst.raw() as u8;
            stream.current.last_destination = None;
            if value.index() >= FIRST_WIDE_SLOT {
                let positions = &mut stream.current.operand_positions;
                let noted = positions.iter().rposition(|position| position.offset == last.position);
                positions.remove(noted.expect("a wide register has a position"));
            }
            if !dst.is_register() || dst.index() >= FIRST_WIDE_SLOT {
                stream.current.operand_positions.push(OperandPosition {
                    offset: last.position,
                    operand: dst,
                });
            }
            if dst.is_argument() {
                stream.number_of_arguments = stream.number_of_arguments.max(dst.index() + 1);
            }
            return;
        }
        self.emit_mov(dst, value);
    }

    // --- Labels and jumps ---

    #[inline(always)]
    pub(super) fn new_label(&mut self) -> Label {
        let stream = &mut self.context.stream;
        let label = Label(u32_from_usize(stream.labels.len()));
        stream.labels.push(UNBOUND);
        stream.label_is_referenced.push(false);
        label
    }

    pub(super) fn bind_label(&mut self, label: Label) {
        let stream = &mut self.context.stream;
        let segment = &mut stream.current;
        if let Some(jump) = segment.last_jump
            && jump.target == label
            && jump.end as usize == segment.bytes.len()
        {
            // NB: Nothing else knows about this jump, so that it is as if it never was.
            segment.bytes.truncate(jump.start as usize);
            segment.clamp_last_strict_range();
            segment.label_positions.truncate(jump.label_position_count as usize);
            segment.dead = false;
        }
        if stream.label_is_referenced[label.0 as usize] {
            segment.dead = false;
        }
        stream.labels[label.0 as usize] = u32_from_usize(segment.bytes.len());
        stream.begin_block();
    }

    /// Goes to `target`, around a loop if that is already bound.
    #[inline(always)]
    pub(super) fn jump(&mut self, target: Label) {
        if self.context.stream.current.dead {
            return;
        }
        let stream = &self.context.stream;
        let start = u32_from_usize(stream.current.bytes.len());
        let label_position_count = u32_from_usize(stream.current.label_positions.len());
        self.put(op::Jump { target });
        let stream = &mut self.context.stream;
        stream.current.last_jump = Some(LastJump {
            start,
            end: u32_from_usize(stream.current.bytes.len()),
            target,
            label_position_count,
        });
    }

    /// Takes the comparison that made `condition` back, if that is what the code just did.
    #[inline(always)]
    fn take_last_comparison(&mut self, condition: Operand) -> Option<Comparison> {
        let stream = &mut self.context.stream;
        let comparison = stream.current.last_comparison?;
        if comparison.dst != condition || comparison.end as usize != stream.current.bytes.len() {
            return None;
        }
        stream.current.bytes.truncate(comparison.start as usize);
        stream.current.clamp_last_strict_range();
        stream
            .current
            .operand_positions
            .truncate(comparison.operand_position_count as usize);
        stream.current.last_comparison = None;
        stream.current.last_destination = None;
        Some(comparison.comparison)
    }

    fn constant_truthiness(&self, condition: Operand) -> Option<bool> {
        if !condition.is_constant() {
            return None;
        }
        self.context.constants.get(condition).and_then(constant_to_boolean)
    }

    /// Falls through if `condition` holds, and otherwise goes to `target`.
    #[inline(always)]
    pub(super) fn jump_unless(&mut self, condition: Operand, target: Label) {
        self.branch(condition, false, target);
    }

    /// Goes to `target` if `condition` holds, and otherwise falls through.
    #[inline(always)]
    pub(super) fn jump_if(&mut self, condition: Operand, target: Label) {
        self.branch(condition, true, target);
    }

    /// Goes to `target` if the truthiness of `condition` is `expected`, and otherwise falls through.
    fn branch(&mut self, condition: Operand, expected: bool, target: Label) {
        if let Some(is_truthy) = self.constant_truthiness(condition) {
            if is_truthy == expected {
                self.jump(target);
            }
            return;
        }
        if let Some(comparison) = self.take_last_comparison(condition) {
            let next = self.new_label();
            if expected {
                self.put_fused_jump(comparison, target, next);
            } else {
                self.put_fused_jump(comparison, next, target);
            }
            self.bind_label(next);
            return;
        }
        if expected {
            self.put(op::JumpTrue { condition, target });
        } else {
            self.put(op::JumpFalse { condition, target });
        }
    }

    /// Branches on a comparison without materializing its boolean result.
    pub(super) fn emit_comparison_jump(
        &mut self,
        operator: BinaryOp,
        lhs: Operand,
        rhs: Operand,
        true_target: Label,
        false_target: Label,
    ) {
        let arith_feedback = self.next_arith_feedback();
        let comparison = Comparison {
            operator,
            arith_feedback,
            lhs,
            rhs,
            source_offset: self.current_source_offset,
        };
        self.put_fused_jump(comparison, true_target, false_target);
    }

    fn put_fused_jump(&mut self, comparison: Comparison, true_target: Label, false_target: Label) {
        let Comparison {
            operator,
            arith_feedback,
            lhs,
            rhs,
            source_offset,
        } = comparison;
        let (operator, true_target, false_target) = match operator {
            BinaryOp::LooselyInequals => (BinaryOp::LooselyEquals, false_target, true_target),
            BinaryOp::StrictlyInequals => (BinaryOp::StrictlyEquals, false_target, true_target),
            _ => (operator, true_target, false_target),
        };
        // NB: An exception from the comparison points at its operator, not at the statement that branches on it.
        let position = core::mem::replace(&mut self.current_source_offset, source_offset);
        macro_rules! fused {
            ($($operator:ident => $jump:ident;)*) => {
                match operator {
                    $(BinaryOp::$operator => {
                        self.put(op::$jump { arith_feedback, lhs, rhs, true_target, false_target });
                    })*
                    _ => unreachable!("only comparisons get fused"),
                }
            };
        }
        fused!(
            LessThan => JumpLessThan;
            LessThanEquals => JumpLessThanEquals;
            GreaterThan => JumpGreaterThan;
            GreaterThanEquals => JumpGreaterThanEquals;
            LooselyEquals => JumpLooselyEquals;
            StrictlyEquals => JumpStrictlyEquals;
        );
        self.current_source_offset = position;
    }

    // --- Leaves ---

    #[inline(always)]
    pub(super) fn value_of_constant(&mut self, operand: Operand) {
        self.push_value(operand, self.next_temporary());
    }

    #[inline(always)]
    pub(super) fn value_of_number(&mut self, number: f64) {
        let operand = self.context.constants.add_number(number);
        self.value_of_constant(operand);
    }

    pub(super) fn value_of_this(&mut self) {
        if self.this_value_needs_resolution && !self.context.stream.has_resolved_this {
            self.put(op::ResolveThisBinding {});
            let stream = &mut self.context.stream;
            stream.has_resolved_this = true;
            stream.has_resolved_this_for_good = !stream.has_left_entry;
        }
        self.value_of_constant(Operand::register(Register::THIS_VALUE));
    }

    /// Leaves the slot of the parameter alone, since the function's legacy `arguments` property reads the passed argument
    /// from there.
    fn throw_parameter_is_not_initialized(&mut self, argument: Operand) {
        let (name, _) = self.context.scope.parameters[argument.index() as usize];
        let message = utf16_formatted("Binding {} is not initialized", &[&self.tree.name_text(name)]);
        let error_string = self.intern_string_text(Utf16View::of_string(&message));
        let first_temporary = self.next_temporary();
        let error = self.temporary();
        self.put(op::NewReferenceError {
            dst: error,
            error_string,
        });
        self.put(op::Throw { src: error });
        self.release_temporaries_from(first_temporary);
    }

    #[inline(always)]
    fn check_local_is_initialized(&mut self, local: Operand, initialized: bool) {
        if local.is_argument() {
            if self
                .context
                .scope
                .current_parameter
                .is_some_and(|index| local.index() >= index)
            {
                self.throw_parameter_is_not_initialized(local);
            }
        } else if !initialized && self.context.scope.is_local_lexical(local.index()) {
            // NB: The initializer of a local sees it in its dead zone, whatever the iteration before left in there.
            let is_being_initialized = self.context.stream.values.iter().any(|value| {
                matches!(
                    value.kind,
                    ValKind::Target(Target::Local {
                        local: target,
                        initializes: Some(_),
                        ..
                    }) if target == local
                )
            });
            if is_being_initialized {
                let empty = self.context.constants.add_empty();
                self.emit_mov(local, empty);
            }
            self.put(op::ThrowIfTDZ { src: local });
        }
    }

    /// The value of a reference to `ident`.
    #[inline(always)]
    pub(super) fn value_of_identifier(&mut self, ident: Identifier) {
        let first_temporary = self.next_temporary();
        match ident {
            Identifier::Local { slot, initialized, .. } => {
                self.check_local_is_initialized(slot, initialized);
                self.context.scope.note_local_read(slot);
                self.push_value(slot, first_temporary);
            }
            Identifier::Global(name) => {
                let constant = match self.name_class(name) {
                    NameClass::Undefined => Some(self.context.constants.add_undefined()),
                    NameClass::NaN => Some(self.context.constants.add_number(f64::NAN)),
                    NameClass::Infinity => Some(self.context.constants.add_number(f64::INFINITY)),
                    _ => self.builtin_constant(name),
                };
                if let Some(constant) = constant {
                    self.push_value(constant, first_temporary);
                    return;
                }
                let identifier = self.intern_identifier(name);
                let cache = self.next_global_variable_cache();
                let value_feedback = self.next_value_feedback();
                self.push_result_of(first_temporary, |dst| op::GetGlobal {
                    value_feedback,
                    dst,
                    identifier,
                    cache,
                });
            }
            Identifier::Environment { name, initialized } => {
                let identifier = self.intern_identifier(name);
                self.push_result(first_temporary, |generator, dst| {
                    emit_get_binding(generator, dst, identifier, initialized);
                });
            }
        }
    }

    /// What `typeof ident` gives, which unlike a reference does not throw for a name that nothing binds.
    /// The keyword is at `position`.
    pub(super) fn value_of_typeof_identifier(&mut self, ident: Identifier, position: SourceOffset) {
        let first_temporary = self.next_temporary();
        match ident {
            Identifier::Local { slot, initialized, .. } => {
                self.check_local_is_initialized(slot, initialized);
                self.context.scope.note_local_read(slot);
                self.push_result_of(first_temporary, |dst| op::Typeof { dst, src: slot });
            }
            Identifier::Global(name) => {
                self.current_source_offset = position;
                let identifier = self.intern_identifier(name);
                let cache = self.next_global_variable_cache();
                self.push_result_of(first_temporary, |dst| op::TypeofGlobal { dst, identifier, cache });
            }
            Identifier::Environment { name, initialized } => {
                self.current_source_offset = position;
                let identifier = self.intern_identifier(name);
                self.push_result(first_temporary, |generator, dst| {
                    emit_typeof_binding(generator, dst, identifier, initialized);
                });
            }
        }
    }

    // --- Member access ---

    /// `value.name`, for the value on top of the stack.
    #[inline(always)]
    pub(super) fn value_of_member(&mut self, name: Name) {
        if matches!(self.top_value_kind(), ValKind::FrameArguments(_)) {
            let key = self.intern_property_key(name);
            if self.context.names.is_length_property_key(key) {
                let first_temporary = self.pop_value().first_temporary;
                self.push_result_of(first_temporary, |dst| op::GetArgumentCount { dst });
                return;
            }
        }
        self.value_of_property(Property::Member(name));
    }

    pub(super) fn put_get(&mut self, dst: Operand, base: Operand, key: PropertyKey) {
        match key {
            PropertyKey::Named(property) if self.context.names.is_length_property_key(property) => {
                let cache = self.next_property_lookup_cache();
                let keyed_feedback = self.next_keyed_feedback();
                self.put_with_destination(op::GetLength {
                    keyed_feedback,
                    dst,
                    base,
                    cache,
                });
            }
            PropertyKey::Named(property) => {
                let cache = self.next_property_lookup_cache();
                self.put_with_destination(op::GetById {
                    dst,
                    base,
                    property,
                    cache,
                });
            }
            PropertyKey::Computed(property) => {
                let keyed_feedback = self.next_keyed_feedback();
                let cache = self.next_property_lookup_cache();
                self.put_with_destination(op::GetByValue {
                    keyed_feedback,
                    dst,
                    base,
                    property,
                    cache,
                });
            }
        }
    }

    /// `base[key]`, for the two values on top of the stack.
    pub(super) fn value_of_index(&mut self) {
        let values = &self.context.stream.values;
        if let ValKind::FrameArguments(kind) = values[values.len() - 2].kind {
            let (key, _) = self.pop_operand();
            let first_temporary = self.pop_value().first_temporary;
            self.push_result_of(first_temporary, |dst| op::GetArgument {
                dst,
                index: key,
                kind: kind as u8,
            });
            return;
        }
        self.value_of_property(Property::Index);
    }

    #[inline(always)]
    fn pop_property(&mut self, property: Property) -> (Target, u32) {
        let key = match property {
            Property::Member(name) | Property::SuperMember(name) => PropertyKey::Named(self.intern_property_key(name)),
            Property::Index | Property::SuperIndex => {
                let (key, _) = self.pop_operand();
                self.property_key_of_operand(key)
            }
            Property::PrivateMember(name) => {
                let (base, first_temporary) = self.pop_operand();
                return (Target::Private { base, name }, first_temporary);
            }
        };
        if matches!(property, Property::SuperMember(_) | Property::SuperIndex) {
            let this_value = self.pop_value();
            debug_assert!(matches!(this_value.kind, ValKind::SuperThis));
            let base = self.temporary();
            self.put(op::ResolveSuperBase { dst: base });
            return (Target::Super { base, key }, this_value.first_temporary);
        }
        let (base, first_temporary) = self.pop_operand();
        (Target::Property { base, key }, first_temporary)
    }

    #[inline(always)]
    pub(super) fn value_of_property(&mut self, property: Property) {
        let (reference, first_temporary) = self.pop_property(property);
        self.push_result(first_temporary, |generator, dst| {
            generator.put_get_of_target(dst, reference);
        });
    }

    pub(super) fn callee_of_property(&mut self, property: Property) {
        let (reference, first_temporary) = self.pop_property(property);
        let callee = self.temporary();
        self.put_get_of_target(callee, reference);
        let this_value = match reference {
            Target::Property { base, .. } | Target::Private { base, .. } => base,
            Target::Super { .. } => Operand::register(Register::THIS_VALUE),
            Target::Local { .. } | Target::Name { .. } | Target::Invalid(_) => unreachable!("this is no property"),
        };
        self.push_callee(callee, this_value, first_temporary);
    }

    pub(super) fn target_of_property(&mut self, property: Property) {
        let (reference, first_temporary) = self.pop_property(property);
        self.push(ValKind::Target(reference), first_temporary);
    }

    // --- Properties of `super` and private names ---

    /// `this`, for the property of `super` that comes next.
    pub(super) fn value_of_super_this(&mut self) {
        let first_temporary = self.next_temporary();
        self.value_of_this();
        self.drop_value();
        self.push(ValKind::SuperThis, first_temporary);
    }

    /// `super` as what gets called, whose constructor comes before the arguments.
    pub(super) fn value_of_super_constructor(&mut self) {
        self.push_result_of(self.next_temporary(), |dst| op::GetSuperConstructor { dst });
    }

    /// `super(...)`, with the array of arguments on top of the stack.
    pub(super) fn super_call(&mut self) {
        let (arguments, _) = self.pop_operand();
        let (super_constructor, first_temporary) = self.pop_operand();
        let call_feedback = self.next_call_feedback();
        self.push_result(first_temporary, |generator, dst| {
            generator.put(op::SuperCallWithArgumentArray {
                call_feedback,
                dst,
                super_constructor,
                arguments,
            });
            generator.bind_this_from_super_call(dst);
        });
    }

    /// `super(...)` without spread arguments, whose arguments are on top of the stack above the super constructor.
    pub(super) fn super_call_with_operands(&mut self, argument_count: usize) {
        self.with_operands(argument_count, |generator, arguments| {
            let (super_constructor, first_temporary) = generator.pop_operand();
            let call_feedback = generator.next_call_feedback();
            generator.push_result(first_temporary, |generator, dst| {
                generator.put(op::SuperCall {
                    call_feedback,
                    dst,
                    super_constructor,
                    arguments,
                });
                generator.bind_this_from_super_call(dst);
            });
        });
    }

    pub(super) fn private_name_in(&mut self, name: Name) {
        let (base, first_temporary) = self.pop_operand();
        let property = intern_private_name(self, name);
        self.push_result_of(first_temporary, |dst| op::HasPrivateId { dst, base, property });
    }

    fn put_get_private(&mut self, dst: Operand, base: Operand, name: Name) {
        let property = intern_private_name(self, name);
        let cache = self.next_property_lookup_cache();
        self.put_with_destination(op::GetPrivateById {
            dst,
            base,
            property,
            cache,
        });
    }

    pub(super) fn value_of_new_target(&mut self) {
        self.push_result_of(self.next_temporary(), |dst| op::GetNewTarget { dst });
    }

    // --- Callees ---

    pub(super) fn callee_of_identifier(&mut self, ident: Identifier, position: SourceOffset) {
        if self.builtin_abstract_operations_enabled
            && let Identifier::Global(name) = ident
            && let Some(operation) = BuiltinOperation::from_name(self.tree.name_text(name))
        {
            self.push(ValKind::BuiltinCallee(operation), self.next_temporary());
            return;
        }
        let Identifier::Environment { name, initialized } = ident else {
            self.value_of_identifier(ident);
            return;
        };
        self.current_source_offset = position;
        let first_temporary = self.next_temporary();
        let callee = self.temporary();
        let identifier = self.intern_identifier(name);
        let location = self.binding_location_for_identifier(identifier);
        if location.is_some() {
            emit_get_binding_at(self, callee, identifier, location, initialized);
            self.push_value(callee, first_temporary);
        } else {
            // NB: Inside `with`, the object that the binding is found in is the this value.
            let this_value = self.temporary();
            emit_dynamic_get_callee_and_this_from_environment(self, callee, this_value, identifier);
            self.push_callee(callee, this_value, first_temporary);
        }
    }

    fn push_callee(&mut self, callee: Operand, this_value: Operand, first_temporary: u32) {
        self.push(ValKind::Callee { callee, this_value }, first_temporary);
    }

    // --- Calls ---

    /// Takes the `count` values on top of the stack off it for `use_operands`.
    #[inline(always)]
    fn with_operands(&mut self, count: usize, use_operands: impl FnOnce(&mut Self, &[Operand])) {
        let stream = &mut self.context.stream;
        let mut operands = std::mem::take(&mut stream.operands);
        let start = stream.values.len() - count;
        operands.extend(stream.values.drain(start..).map(|value| value.operand()));
        use_operands(self, &operands);
        operands.clear();
        self.context.stream.operands = operands;
    }

    /// Where the registers of the `count` values on top of the stack start.
    fn first_temporary_of_values(&self, count: usize) -> u32 {
        let values = &self.context.stream.values;
        match values.get(values.len() - count) {
            Some(value) => value.first_temporary,
            None => self.next_temporary(),
        }
    }

    /// Puts an operand list that is too long for an instruction in a new array, which the list then holds in its place.
    /// Returns whether it did.
    pub(super) fn fit_operand_list(&mut self, list: &mut Vec<Operand>) -> bool {
        if list.len() <= MAX_OPERAND_LIST_LENGTH {
            return false;
        }
        let array = self.temporary();
        self.put_new_array(array, list);
        *list = vec![array];
        true
    }

    /// A temporary for an array of `elements`, whose registers start at `first_temporary`.
    fn temporary_for_array(&mut self, elements: &[Operand], first_temporary: u32) -> Operand {
        // NB: The elements past the first instruction get read after the array is written.
        if elements.len() <= MAX_OPERAND_LIST_LENGTH {
            self.release_temporaries_from(first_temporary);
        }
        self.temporary()
    }

    /// Puts what `elements` hold in a new array at `dst`, however many there are.
    fn put_new_array(&mut self, dst: Operand, elements: &[Operand]) {
        let (first, rest) = elements.split_at(elements.len().min(MAX_OPERAND_LIST_LENGTH));
        self.put_with_destination(op::NewArray { dst, elements: first });
        for &src in rest {
            self.put(op::ArrayAppend {
                dst,
                src,
                is_spread: false,
            });
        }
    }

    /// What to call on what for the callee on top of the stack, and where its registers start.
    fn pop_callee(&mut self) -> (Operand, Operand, u32) {
        let value = self.pop_value();
        if let ValKind::Callee { callee, this_value } = value.kind {
            return (callee, this_value, value.first_temporary);
        }
        let undefined = self.context.constants.add_undefined();
        (value.operand(), undefined, value.first_temporary)
    }

    #[inline(always)]
    pub(super) fn call(&mut self, argument_count: usize) {
        let values = &self.context.stream.values;
        let callee = values[values.len() - argument_count - 1];
        if let ValKind::BuiltinCallee(operation) = callee.kind {
            self.with_operands(argument_count, |generator, arguments| {
                generator.pop_value();
                if let (BuiltinOperation::IterateDirect, [iterator]) = (operation, arguments) {
                    generator.push(ValKind::DirectIterator(*iterator), callee.first_temporary);
                    return;
                }
                generator.push_result(callee.first_temporary, |generator, dst| {
                    generator.emit_builtin_operation(operation, arguments, dst);
                });
            });
            return;
        }
        self.with_operands(argument_count, |generator, arguments| {
            let (callee, this_value, first_temporary) = generator.pop_callee();
            generator.push_result(first_temporary, |generator, dst| {
                generator.put_call(dst, callee, this_value, arguments);
            });
        });
    }

    pub(super) fn construct(&mut self, argument_count: usize) {
        self.with_operands(argument_count, |generator, arguments| {
            let (callee, first_temporary) = generator.pop_operand();
            let call_feedback = generator.next_call_feedback();
            generator.push_result_of(first_temporary, |dst| op::CallConstruct {
                call_feedback,
                dst,
                callee,
                arguments,
            });
        });
    }

    /// A call of the name `eval`, which is a direct eval if that is what the name means by then.
    pub(super) fn direct_eval(&mut self, argument_count: usize) {
        self.with_operands(argument_count, |generator, arguments| {
            let (callee, this_value, first_temporary) = generator.pop_callee();
            let call_feedback = generator.next_call_feedback();
            generator.push_result_of(first_temporary, |dst| op::CallDirectEval {
                call_feedback,
                dst,
                callee,
                this_value,
                arguments,
            });
        });
    }

    pub(super) fn direct_eval_with_array(&mut self) {
        let (arguments, _) = self.pop_operand();
        let (callee, this_value, first_temporary) = self.pop_callee();
        let call_feedback = self.next_call_feedback();
        self.push_result_of(first_temporary, |dst| op::CallDirectEvalWithArgumentArray {
            call_feedback,
            dst,
            callee,
            this_value,
            arguments,
        });
    }

    /// A call of what is below the array of arguments on top of the stack.
    pub(super) fn call_with_array(&mut self) {
        let (arguments, _) = self.pop_operand();
        let (callee, this_value, first_temporary) = self.pop_callee();
        let call_feedback = self.next_call_feedback();
        self.push_result_of(first_temporary, |dst| op::CallWithArgumentArray {
            call_feedback,
            dst,
            callee,
            this_value,
            arguments,
        });
    }

    /// A call that spreads the rest parameter after `count` explicit arguments.
    pub(super) fn call_with_rest_arguments(&mut self, rest: Operand, rest_index: u32, count: usize) {
        self.with_operands(count, |generator, arguments| {
            let (callee, this_value, first_temporary) = generator.pop_callee();
            let call_feedback = generator.next_call_feedback();
            // NB: Only a call that is emitted counts, as only its operands count as uses of the rest parameter.
            if !generator.is_stream_dead() {
                generator.context.stream.calls_with_rest_arguments += 1;
            }
            generator.push_result_of(first_temporary, |dst| op::CallWithRestArguments {
                call_feedback,
                dst,
                callee,
                this_value,
                rest,
                rest_index,
                arguments,
            });
        });
    }

    pub(super) fn construct_with_array(&mut self) {
        let (arguments, _) = self.pop_operand();
        let (callee, first_temporary) = self.pop_operand();
        let call_feedback = self.next_call_feedback();
        self.push_result_of(first_temporary, |dst| op::CallConstructWithArgumentArray {
            call_feedback,
            dst,
            callee,
            arguments,
        });
    }

    /// A list starts to be built as an array, so that the `count` elements before this go into an array, and the ones
    /// after it get appended to that as they come.
    pub(super) fn array_begin(&mut self, count: usize) {
        let first_temporary = self.first_temporary_of_values(count);
        self.with_operands(count, |generator, elements| {
            let dst = generator.temporary_for_array(elements, first_temporary);
            generator.put_new_array(dst, elements);
            let position = generator.current_source_offset;
            generator.push(ValKind::ArrayList { array: dst, position }, first_temporary);
        });
    }

    /// Appends the value on top of the stack to the array below it, or all that it iterates over if `is_spread`.
    pub(super) fn append_element(&mut self, is_spread: bool) {
        let (src, _) = self.pop_operand();
        let ValKind::ArrayList { array, position } = self.top_value_kind() else {
            unreachable!("an array is being built");
        };
        // NB: Going through what gets spread is up to what the list belongs to.
        self.current_source_offset = position;
        self.put(op::ArrayAppend {
            dst: array,
            src,
            is_spread,
        });
        self.release_temporaries_from(array.index() + 1);
    }

    // --- Optional chains ---

    /// `?.`, after the value on top of the stack: what follows only happens if that is neither `null` nor `undefined`.
    pub(super) fn optional_link(&mut self, is_first_of_chain: bool) {
        self.copy_locals_below(1);
        if is_first_of_chain {
            let stream = &mut self.context.stream;
            let (base, around) = stream.values.split_last().expect("a chain has a base");
            let first_temporary = base.first_temporary;
            // NB: What a copy of a local holds for the code around the chain stays there.
            let dst = first_temporary.max(around.last().map_or(0, |value| value.copies_end));
            stream.temporary_count = stream.temporary_count.max(dst + 1);
            let short_circuit = self.new_label();
            self.context.stream.controls.push(Control::Chain {
                dst: Operand::register(Register(dst)),
                short_circuit,
                first_temporary,
            });
        }
        let short_circuit = self
            .context
            .stream
            .controls
            .iter()
            .rev()
            .find_map(|control| match control {
                Control::Chain { short_circuit, .. } => Some(*short_circuit),
                _ => None,
            })
            .expect("a chain is going on");
        let condition = self.context.stream.values.last().expect("a chain has a base").operand();
        let next = self.new_label();
        self.put(op::JumpNullish {
            condition,
            true_target: short_circuit,
            false_target: next,
        });
        self.bind_label(next);
    }

    pub(super) fn chain_end(&mut self, is_delete: bool) {
        let Some(Control::Chain {
            dst,
            short_circuit,
            first_temporary,
        }) = self.context.stream.controls.pop()
        else {
            unreachable!("an optional chain is what is going on")
        };
        let this_value = if let ValKind::Callee {
            callee,
            this_value: src,
        } = self.top_value_kind()
        {
            self.drop_value();
            let this_value = self.temporary();
            self.emit_mov(this_value, src);
            self.emit_mov(dst, callee);
            Some(this_value)
        } else {
            let (value, _) = self.pop_operand();
            self.move_value_to(dst, value);
            None
        };
        let end = self.new_label();
        self.jump(end);
        self.bind_label(short_circuit);
        let src = if is_delete {
            self.context.constants.add_boolean(true)
        } else {
            self.context.constants.add_undefined()
        };
        self.emit_mov(dst, src);
        if let Some(this_value) = this_value {
            self.emit_mov(this_value, src);
        }
        self.bind_label(end);
        if let Some(this_value) = this_value {
            self.push_callee(dst, this_value, first_temporary);
        } else {
            self.release_temporaries_from(dst.index() + 1);
            self.push_value(dst, first_temporary);
        }
    }

    // --- Operators ---

    #[inline(always)]
    pub(super) fn binary(&mut self, operator: BinaryOp) {
        let (rhs, _) = self.pop_operand();
        let (lhs, first_temporary) = self.pop_operand();
        if lhs.is_constant() && rhs.is_constant() {
            let folded = try_constant_fold_binary(&mut self.context.constants, operator, lhs, rhs);
            if let Some(folded) = folded {
                self.release_temporaries_from(first_temporary);
                self.push_value(folded, first_temporary);
                return;
            }
        }
        // NB: Operands of bitwise operators that are constants get converted right away.
        let rhs = self.bitwise_constant_operand(operator, rhs);
        self.release_temporaries_from(first_temporary);
        let dst = self.temporary();
        let stream = &self.context.stream;
        let start = u32_from_usize(stream.current.bytes.len());
        let operand_position_count = u32_from_usize(stream.current.operand_positions.len());
        if let Some(arith_feedback) = emit_binary_op(self, operator, dst, lhs, rhs) {
            let stream = &mut self.context.stream;
            stream.current.last_comparison = Some(LastComparison {
                start,
                end: u32_from_usize(stream.current.bytes.len()),
                operand_position_count,
                dst,
                comparison: Comparison {
                    operator,
                    arith_feedback,
                    lhs,
                    rhs,
                    source_offset: self.current_source_offset,
                },
            });
        }
        self.push_value(dst, first_temporary);
    }

    fn bitwise_constant_operand(&mut self, operator: BinaryOp, rhs: Operand) -> Operand {
        if !rhs.is_constant() {
            return rhs;
        }
        let Some(ConstantValue::Number(number)) = self.context.constants.get(rhs) else {
            return rhs;
        };
        let number = *number;
        match operator {
            BinaryOp::BitwiseAnd | BinaryOp::BitwiseOr | BinaryOp::BitwiseXor => self
                .context
                .constants
                .add_i32(crate::bytecode::constant_fold::to_int32(number)),
            BinaryOp::LeftShift | BinaryOp::RightShift | BinaryOp::UnsignedRightShift => self
                .context
                .constants
                .add_number(f64::from(crate::bytecode::constant_fold::to_u32(number))),
            _ => rhs,
        }
    }

    pub(super) fn unary(&mut self, operator: UnaryOp) {
        let (src, first_temporary) = self.pop_operand();
        let constant = match operator {
            UnaryOp::Void => Some(self.context.constants.add_undefined()),
            _ if src.is_constant() => try_constant_fold_unary(&mut self.context.constants, operator, src),
            _ => None,
        };
        if let Some(constant) = constant {
            self.release_temporaries_from(first_temporary);
            self.push_value(constant, first_temporary);
            return;
        }
        match operator {
            UnaryOp::Not => self.push_result_of(first_temporary, |dst| op::Not { dst, src }),
            UnaryOp::Typeof => self.push_result_of(first_temporary, |dst| op::Typeof { dst, src }),
            UnaryOp::BitwiseNot => {
                let arith_feedback = self.next_arith_feedback();
                self.push_result_of(first_temporary, |dst| op::BitwiseNot {
                    arith_feedback,
                    dst,
                    src,
                });
            }
            UnaryOp::Plus => {
                let arith_feedback = self.next_arith_feedback();
                self.push_result_of(first_temporary, |dst| op::UnaryPlus {
                    arith_feedback,
                    dst,
                    src,
                });
            }
            UnaryOp::Minus => {
                let arith_feedback = self.next_arith_feedback();
                self.push_result_of(first_temporary, |dst| op::UnaryMinus {
                    arith_feedback,
                    dst,
                    src,
                });
            }
            UnaryOp::Void | UnaryOp::Delete => unreachable!("these get handled elsewhere"),
        }
    }

    /// `delete ident`.
    pub(super) fn value_of_delete_identifier(&mut self, ident: Identifier) {
        let first_temporary = self.next_temporary();
        let name = match ident {
            Identifier::Local { .. } => {
                let no = self.context.constants.add_boolean(false);
                self.push_value(no, first_temporary);
                return;
            }
            Identifier::Global(name) | Identifier::Environment { name, .. } => name,
        };
        let identifier = self.intern_identifier(name);
        self.push_result_of(first_temporary, |dst| op::DeleteVariable { dst, identifier });
    }

    /// `delete` of the value on top of the stack, which is no reference.
    pub(super) fn delete_value(&mut self) {
        let (_, first_temporary) = self.pop_operand();
        self.release_temporaries_from(first_temporary);
        let yes = self.context.constants.add_boolean(true);
        self.push_value(yes, first_temporary);
    }

    pub(super) fn value_of_import_meta(&mut self) {
        self.push_result_of(self.next_temporary(), |dst| op::GetImportMeta { dst });
    }

    /// `import(specifier, options)`, for the two on top of the stack.
    pub(super) fn import_call(&mut self, has_options: bool) {
        let options = if has_options {
            self.pop_operand().0
        } else {
            self.context.constants.add_undefined()
        };
        let (specifier, first_temporary) = self.pop_operand();
        self.push_result_of(first_temporary, |dst| op::ImportCall {
            dst,
            specifier,
            options,
        });
    }

    /// `delete` of the target on top of the stack.
    pub(super) fn delete_target(&mut self) {
        let (target, first_temporary) = self.pop_target();
        match target {
            Target::Property { base, key } => match key {
                PropertyKey::Named(property) => {
                    self.push_result_of(first_temporary, |dst| op::DeleteById { dst, base, property });
                }
                PropertyKey::Computed(property) => {
                    self.push_result_of(first_temporary, |dst| op::DeleteByValue { dst, base, property });
                }
            },
            Target::Super { .. } => {
                let error_string = self.intern_string_text(utf16!("Can't delete a property on 'super'").into());
                self.push_result(first_temporary, |generator, dst| {
                    generator.put(op::NewReferenceError { dst, error_string });
                    generator.put(op::Throw { src: dst });
                });
            }
            _ => unreachable!("only a reference to a property gets here"),
        }
    }

    /// The value on top of the stack is what code tries to write to, which takes an exception once it got evaluated.
    pub(super) fn invalid_target(&mut self) {
        let (_, first_temporary) = self.pop_operand();
        self.release_temporaries_from(first_temporary);
        let dst = self.temporary();
        let error_string = self.intern_string_text(utf16!("Invalid left-hand side in assignment").into());
        self.put(op::NewReferenceError { dst, error_string });
        self.put(op::Throw { src: dst });
        self.push(ValKind::Target(Target::Invalid(dst)), first_temporary);
    }

    /// A write to the invalid target on top of the stack is an expression like any other for what comes after it, which is
    /// code that never runs.
    pub(super) fn result_of_invalid_target(&mut self) {
        let (target, first_temporary) = self.pop_target();
        let Target::Invalid(value) = target else {
            unreachable!("this can be written")
        };
        self.push_value(value, first_temporary);
    }

    // --- Suspending ---

    /// A yield or await resumes at the next instruction, which starts a block of its own.
    pub(super) fn suspend(&mut self, instruction: impl TypedInstruction) {
        self.put(instruction);
        self.context.stream.begin_block();
    }

    /// Awaits the value on top of the stack.
    pub(super) fn await_value(&mut self, consumed_immediately: bool) {
        let (value, first_temporary) = self.pop_operand();
        let src = generate_await_of_value(self, value);
        if consumed_immediately {
            self.release_temporaries_from(first_temporary);
            self.push_value(src, first_temporary);
        } else {
            self.push_result_of(first_temporary, |dst| op::Mov { dst, src });
        }
    }

    /// Yields the value on top of the stack if there is one, or what it iterates over if `is_yield_from`.
    pub(super) fn yield_value(&mut self, has_value: bool, is_yield_from: bool) {
        let (value, first_temporary) = if has_value {
            self.pop_operand()
        } else {
            (self.context.constants.add_undefined(), self.next_temporary())
        };
        let held = self.hold_registers();
        let result = generate_yield_of_value(self, value, is_yield_from);
        self.release_held_registers(held);
        self.push_result(first_temporary, |generator, dst| generator.emit_mov(dst, result));
    }

    // --- Branches inside expressions ---

    /// Branch labels only have forward jumps. If a constant test left one unused, binding
    /// it would prevent folding a jump across the discarded arm, including any nested branches.
    fn bind_branch_label(&mut self, label: Label) {
        if self.context.stream.label_is_referenced[label.0 as usize] {
            self.bind_label(label);
        }
    }

    fn pop_test_operand(&mut self) -> (Operand, u32, bool) {
        if let ValKind::NegatedTest(operand) = self.top_value_kind() {
            return (operand, self.pop_value().first_temporary, true);
        }
        let (operand, first_temporary) = self.pop_operand();
        (operand, first_temporary, false)
    }

    pub(super) fn negate_test(&mut self) {
        let value = self.context.stream.values.last_mut().expect("a test was evaluated");
        value.kind = match value.kind {
            ValKind::NegatedTest(operand) => ValKind::Value(operand),
            _ => ValKind::NegatedTest(value.operand()),
        };
        // In !(a || b) the pending jump on a now leads to the false arm, and vice versa for &&.
        if let Some(operator) = self.shared_branches() {
            self.share_branches(negated_logical_operator(operator));
        }
    }

    /// When a test ends in `&&` or `||`, its left operand already branched. Send that
    /// branch directly to its arm and test only the right operand here.
    fn branch_on_test(&mut self, expression: bool) -> (Label, u32) {
        let (test, first_temporary, negated) = self.pop_test_operand();
        let (else_label, then_label, first_temporary) = if let Some(operator) = self.shared_branches() {
            // logical_after_left already copied the locals on the stack.
            let BranchExpression {
                pending,
                first_temporary,
                ..
            } = self.pop_branch_expression();
            match operator {
                LogicalOp::And => (pending, None, first_temporary),
                LogicalOp::Or => (self.new_label(), Some(pending), first_temporary),
                LogicalOp::NullishCoalescing => unreachable!("a nullish test does not decide truthiness"),
            }
        } else {
            if expression {
                self.copy_locals_on_stack();
            }
            (self.new_label(), None, first_temporary)
        };
        self.branch(test, negated, else_label);
        if let Some(then_label) = then_label {
            self.bind_branch_label(then_label);
        }
        (else_label, first_temporary)
    }

    pub(super) fn pop_test(&mut self) -> Test {
        let (value, _, negated) = self.pop_test_operand();
        let shared = self
            .shared_branches()
            .map(|operator| (operator, self.pop_branch_expression().pending));
        Test { value, negated, shared }
    }

    pub(super) fn jump_if_test(&mut self, test: Test, target: Label) {
        match test.shared {
            None => self.branch(test.value, !test.negated, target),
            Some((LogicalOp::And, pending)) => {
                self.branch(test.value, !test.negated, target);
                self.bind_branch_label(pending);
            }
            Some((LogicalOp::Or, pending)) => {
                let next = self.new_label();
                self.branch(test.value, test.negated, next);
                self.bind_branch_label(pending);
                self.jump(target);
                self.bind_label(next);
            }
            Some((LogicalOp::NullishCoalescing, _)) => unreachable!("a nullish test does not decide truthiness"),
        }
    }

    /// The value on top of the stack is the test of a conditional expression.
    pub(super) fn conditional_after_test(&mut self, result_use: ResultUse) {
        let (else_label, first_temporary) = self.branch_on_test(true);
        self.release_temporaries_from(first_temporary);
        let result = self.branch_result(result_use);
        self.push_branch_expression(BranchExpression {
            result,
            pending: else_label,
            first_temporary,
            shared: None,
        });
    }

    pub(super) fn conditional_after_consequent(&mut self) {
        let mut expression = self.pop_branch_expression();
        let else_label = expression.pending;
        match expression.result {
            BranchResult::Return => self.return_statement(true),
            BranchResult::Value(dst) => self.finish_branch_value(dst),
            BranchResult::Discard | BranchResult::Test => self.discard_value(),
        }
        if !matches!(expression.result, BranchResult::Return) {
            expression.pending = self.new_label();
            self.jump(expression.pending);
        }
        self.bind_branch_label(else_label);
        self.push_branch_expression(expression);
    }

    /// The value on top of the stack is the left side of `&&`, `||` or `??`.
    pub(super) fn logical_after_left(&mut self, operator: LogicalOp, result_use: ResultUse) {
        debug_assert!(result_use != ResultUse::Return);
        let (left, first_temporary, negated) = self.pop_test_operand();
        let expression = if self.shared_branches().is_some() {
            BranchExpression {
                shared: None,
                ..self.pop_branch_expression()
            }
        } else {
            self.copy_locals_on_stack();
            self.release_temporaries_from(first_temporary);
            BranchExpression {
                result: self.branch_result(result_use),
                pending: self.new_label(),
                first_temporary,
                shared: None,
            }
        };
        let condition = if let BranchResult::Value(dst) = expression.result {
            self.move_value_to(dst, left);
            // NB: The value of a comparison is what the expression gives if it short-circuits.
            self.context.stream.current.last_comparison = None;
            dst
        } else {
            left
        };
        let operator = if negated {
            negated_logical_operator(operator)
        } else {
            operator
        };
        self.jump_if_short_circuited(operator, condition, expression.pending);
        self.push_branch_expression(expression);
    }

    fn jump_if_short_circuited(&mut self, operator: LogicalOp, dst: Operand, end_label: Label) {
        match operator {
            LogicalOp::And => self.jump_unless(dst, end_label),
            LogicalOp::Or => self.jump_if(dst, end_label),
            LogicalOp::NullishCoalescing => {
                let next = self.new_label();
                self.put(op::JumpNullish {
                    condition: dst,
                    true_target: next,
                    false_target: end_label,
                });
                self.bind_label(next);
            }
        }
    }

    pub(super) fn is_tested_branch_expression(&self) -> bool {
        matches!(
            self.context.stream.controls.last(),
            Some(Control::BranchExpression(BranchExpression {
                result: BranchResult::Test,
                ..
            }))
        )
    }

    pub(super) fn share_branches(&mut self, operator: LogicalOp) {
        let Some(Control::BranchExpression(expression)) = self.context.stream.controls.last_mut() else {
            unreachable!("a logical expression is what is going on")
        };
        expression.shared = Some(operator);
    }

    fn shared_branches(&self) -> Option<LogicalOp> {
        match self.context.stream.controls.last() {
            Some(Control::BranchExpression(expression)) => expression.shared,
            _ => None,
        }
    }

    fn branch_result(&mut self, result_use: ResultUse) -> BranchResult {
        match result_use {
            ResultUse::Value => BranchResult::Value(self.temporary()),
            ResultUse::Return => BranchResult::Return,
            ResultUse::Discard => BranchResult::Discard,
            ResultUse::Test => BranchResult::Test,
        }
    }

    fn push_branch_expression(&mut self, expression: BranchExpression) {
        // The arm we're about to evaluate can use the result register until it supplies the result itself.
        self.release_temporaries_from(expression.first_temporary);
        self.context.stream.controls.push(Control::BranchExpression(expression));
    }

    fn pop_branch_expression(&mut self) -> BranchExpression {
        let Some(Control::BranchExpression(expression)) = self.context.stream.controls.pop() else {
            unreachable!("a logical or conditional expression is what is going on")
        };
        expression
    }

    fn finish_branch_value(&mut self, dst: Operand) {
        let (value, _) = self.pop_operand();
        self.move_value_to(dst, value);
    }

    pub(super) fn end_branch_expression(&mut self) {
        let expression = self.pop_branch_expression();
        // NB: The consequent already returned. The enclosing return consumes the alternate directly.
        if matches!(expression.result, BranchResult::Return) {
            return;
        }
        let BranchResult::Value(dst) = expression.result else {
            // NB: Nothing looks at this value.
            let value = self.pop_value();
            self.bind_branch_label(expression.pending);
            self.push(value.kind, expression.first_temporary);
            return;
        };
        self.finish_branch_value(dst);
        self.release_temporaries_from(dst.index() + 1);
        self.bind_branch_label(expression.pending);
        self.push_value(dst, expression.first_temporary);
    }

    pub(super) fn discard_value(&mut self) {
        let value = self.pop_value();
        self.release_temporaries_from(value.first_temporary);
    }

    // --- Targets ---

    /// `ident` as a reference that gets written.
    pub(super) fn target_of_identifier(&mut self, ident: Identifier, binding: TargetBinding) {
        let first_temporary = self.next_temporary();
        let target = self.reference_to_identifier(ident, binding);
        self.push(ValKind::Target(target), first_temporary);
    }

    fn reference_to_identifier(&mut self, ident: Identifier, binding: TargetBinding) -> Target {
        let (name, mut kind) = match ident {
            Identifier::Local {
                name,
                slot: local,
                is_const,
                initialized,
            } => {
                return Target::Local {
                    local,
                    is_const: is_const && !matches!(binding, TargetBinding::Declared | TargetBinding::Initialize),
                    known_initialized: initialized,
                    initializes: (binding == TargetBinding::Initialize).then_some(name),
                };
            }
            Identifier::Global(name) => (name, NameTargetKind::Global),
            Identifier::Environment { name, initialized } => (
                name,
                NameTargetKind::Lexical {
                    known_initialized: initialized,
                },
            ),
        };

        // NB: Unless it is known where the binding is, the reference is what it is before the value gets evaluated.
        //     A global that is read first is resolved by that read, which throws if it is unresolvable, so SetGlobal
        //     finds it, or throws in strict mode code if it went away since.
        let is_global = kind == NameTargetKind::Global;
        let resolve = match binding {
            TargetBinding::MightAppear => true,
            TargetBinding::Read => !is_global,
            TargetBinding::Declared => {
                // NB: The initializer of such a `var` can change what its name means, so this resolves it first.
                (!is_global || self.strict) && (self.context.scope.is_in_with() || self.context.scope.is_program())
            }
            TargetBinding::Initialize => {
                kind = NameTargetKind::Declaration;
                false
            }
        };
        if resolve {
            let identifier = self.intern_identifier(name);
            if self.environment_coordinate_for_identifier(identifier).is_none() {
                let dst = self.temporary();
                if is_global {
                    let cache = self.next_global_variable_cache();
                    kind = NameTargetKind::ResolvedGlobal { exists: dst, cache };
                    self.put(op::ResolveGlobalBinding { dst, identifier, cache });
                } else {
                    kind = NameTargetKind::Resolved { environment: dst };
                    self.put(op::ResolveBinding { dst, identifier });
                }
            }
        }
        Target::Name { name, kind }
    }

    /// Stores `value` to `target`.
    fn store_to_target(&mut self, target: Target, value: Operand) {
        match target {
            Target::Local { local, is_const, .. } => self.store_to_local(local, value, is_const),
            Target::Name { name, kind } => {
                let identifier = self.intern_identifier(name);
                match kind {
                    NameTargetKind::Global => {
                        let cache = self.next_global_variable_cache();
                        self.put(op::SetGlobal {
                            identifier,
                            src: value,
                            cache,
                        });
                    }
                    NameTargetKind::ResolvedGlobal { exists, cache } => {
                        emit_set_resolved_global(self, identifier, exists, cache, value);
                    }
                    NameTargetKind::Resolved { environment } => self.put(op::SetResolvedBinding {
                        environment,
                        identifier,
                        src: value,
                    }),
                    NameTargetKind::Lexical { known_initialized } => {
                        emit_set_lexical_binding(self, identifier, value, known_initialized);
                    }
                    NameTargetKind::Declaration => emit_initialize_lexical_binding(self, identifier, value),
                }
            }
            Target::Property { base, key } => emit_put(self, base, key, value, libjs_abi::PutKind::Normal),
            Target::Super { base, key } => emit_put_with_this(self, base, key, value),
            Target::Private { base, name } => {
                let property = intern_private_name(self, name);
                let cache = self.next_property_lookup_cache();
                self.put(op::PutPrivateById {
                    base,
                    property,
                    src: value,
                    cache,
                });
            }
            Target::Invalid(_) => {}
        }
        if let Target::Local {
            initializes: Some(name),
            ..
        }
        | Target::Name {
            name,
            kind: NameTargetKind::Declaration,
        } = target
        {
            self.context.scope.mark_initialized(name);
        }
    }

    #[inline(always)]
    fn store_to_local(&mut self, local: Operand, value: Operand, is_const: bool) {
        if is_const {
            self.put(op::ThrowConstAssignment {});
            return;
        }
        // NB: After a branch or a change of exception handler, this store might never run.
        if !self.context.stream.has_left_entry && !self.is_stream_dead() {
            self.context.scope.note_unconditional_store(local);
        }
        self.before_write_to_local(local);
        self.move_value_to(local, value);
    }

    pub(super) fn assign_to_target(&mut self, target: Target, value: Operand) {
        self.check_target_is_initialized(target);
        self.store_to_target(target, value);
    }

    fn check_target_is_initialized(&mut self, target: Target) {
        if let Target::Local {
            local,
            known_initialized,
            ..
        } = target
        {
            self.check_local_is_initialized(local, known_initialized);
        }
    }

    /// A binding that a declaration declared gets `value`, in a way that depends on the `kind` of declaration.
    pub(super) fn store_declared(&mut self, ident: Identifier, value: Operand, kind: DeclarationKind) {
        let target = self.reference_to_identifier(ident, TargetBinding::of_declaration(kind));
        self.store_to_target(target, value);
    }

    /// `target = value`, for the two on top of the stack.
    pub(super) fn assign(&mut self) {
        let (value, _) = self.pop_operand();
        let (target, first_temporary) = self.pop_target();
        self.assign_to_target(target, value);
        let result = target.writable_local().unwrap_or(value);
        // NB: A value in a temporary stays where it is, and the registers above it stay taken with it.
        if result.is_register() && result.index() >= first_temporary {
            self.release_temporaries_from(result.index() + 1);
        } else {
            self.release_temporaries_from(first_temporary);
        }
        self.push_value(result, first_temporary);
    }

    pub(super) fn read_target_of_identifier(&mut self, ident: Identifier) {
        let first_temporary = self.next_temporary();
        let target = self.reference_to_identifier(ident, TargetBinding::Read);
        self.read_target(target, first_temporary);
    }

    pub(super) fn read_target_of_property(&mut self, property: Property) {
        let (target, first_temporary) = self.pop_property(property);
        self.read_target(target, first_temporary);
    }

    /// Leaves `target` on the stack below its value.
    fn read_target(&mut self, mut target: Target, first_temporary: u32) {
        // NB: The key gets converted once, for both the read and the write.
        if let Target::Property {
            base,
            key: PropertyKey::Computed(key),
        }
        | Target::Super {
            base,
            key: PropertyKey::Computed(key),
        } = &mut target
        {
            *key = self.read_modify_write_key(*base, *key);
        }
        self.check_target_is_initialized(target);
        let value_first_temporary = self.next_temporary();
        let value = if let Target::Local { local, .. } = target {
            // NB: Whatever the right side does to the local, the old value is what counts.
            self.context.scope.note_local_read(local);
            local
        } else {
            let dst = self.temporary();
            self.put_get_of_target(dst, target);
            dst
        };
        if let Target::Name {
            kind: NameTargetKind::Lexical { known_initialized },
            ..
        } = &mut target
        {
            // A successful read proves the binding is initialized for the following write.
            *known_initialized = true;
        }
        self.push(ValKind::Target(target), first_temporary);
        self.push_value(value, value_first_temporary);
    }

    fn put_get_of_target(&mut self, dst: Operand, target: Target) {
        match target {
            Target::Name { name, kind } => {
                let identifier = self.intern_identifier(name);
                match kind {
                    NameTargetKind::Global | NameTargetKind::ResolvedGlobal { .. } => {
                        let cache = self.next_global_variable_cache();
                        let value_feedback = self.next_value_feedback();
                        self.put(op::GetGlobal {
                            value_feedback,
                            dst,
                            identifier,
                            cache,
                        });
                    }
                    NameTargetKind::Resolved { environment } => self.put(op::GetResolvedBinding {
                        dst,
                        environment,
                        identifier,
                    }),
                    NameTargetKind::Lexical { known_initialized } => {
                        emit_get_binding(self, dst, identifier, known_initialized);
                    }
                    NameTargetKind::Declaration => unreachable!("a declaration does not read its binding"),
                }
            }
            Target::Property { base, key } => self.put_get(dst, base, key),
            Target::Super { base, key } => emit_get_with_this(self, dst, base, key),
            Target::Private { base, name } => self.put_get_private(dst, base, name),
            Target::Local { .. } | Target::Invalid(_) => unreachable!("there is no instruction to read this"),
        }
    }

    fn read_modify_write_key(&mut self, base: Operand, key: Operand) -> Operand {
        if key.is_constant() {
            return key;
        }
        self.put(op::ThrowIfNullish { src: base });
        let converted = self.temporary();
        self.put(op::ToPrimitiveWithStringHint {
            dst: converted,
            value: key,
        });
        converted
    }

    /// The old value of the target of `&&=`, `||=` or `??=` is on top of the stack, and the value that may replace it comes
    /// next.
    pub(super) fn logical_assignment_after_read(&mut self, operator: LogicalOp) {
        let (dst, _) = self.pop_operand();
        self.copy_locals_below(1);
        let end_label = self.new_label();
        self.jump_if_short_circuited(operator, dst, end_label);
        self.context
            .stream
            .controls
            .push(Control::LogicalAssignment { dst, end_label });
    }

    /// `target &&= value`, for the two on top of the stack.
    pub(super) fn logical_assignment_end(&mut self) {
        let Some(Control::LogicalAssignment { dst, end_label }) = self.context.stream.controls.pop() else {
            unreachable!("a logical assignment is what is going on")
        };
        let (value, _) = self.pop_operand();
        let (target, first_temporary) = self.pop_target();
        if let Target::Local { .. } = target {
            self.store_to_target(target, value);
            self.bind_label(end_label);
            self.release_temporaries_from(first_temporary);
        } else {
            self.move_value_to(dst, value);
            self.store_to_target(target, dst);
            self.bind_label(end_label);
            self.release_temporaries_from(dst.index() + 1);
        }
        self.push_value(dst, first_temporary);
    }

    /// `target op= value`, for the target, the old value and the new one on top of the stack.
    pub(super) fn compound_assign(&mut self, operator: BinaryOp) {
        let (rhs, _) = self.pop_operand();
        let (lhs, _) = self.pop_operand();
        let (target, first_temporary) = self.pop_target();
        if let Some(local) = target.writable_local() {
            self.before_write_to_local(local);
            emit_binary_op(self, operator, local, lhs, rhs);
            self.release_temporaries_from(first_temporary);
            self.push_value(local, first_temporary);
            return;
        }
        let dst = self.temporary();
        emit_binary_op(self, operator, dst, lhs, rhs);
        self.store_to_target(target, dst);
        self.release_temporaries_from(dst.index() + 1);
        self.push_value(dst, first_temporary);
    }

    /// `++` or `--` of the target on top of the stack, with its old value above it, and whether anything looks at the
    /// value of the expression.
    pub(super) fn update(&mut self, operator: UpdateOp, prefixed: bool, value_is_used: bool) {
        let (old_value, _) = self.pop_operand();
        let (target, first_temporary) = self.pop_target();
        if let Target::Local { local, is_const, .. } = target {
            if is_const {
                // NB: The value gets converted to a number before the write fails, and stays what it is.
                let copy = self.temporary();
                self.emit_mov(copy, local);
                let old_value = self.temporary();
                self.put_postfix_update(operator, old_value, copy);
                self.put(op::ThrowConstAssignment {});
                self.push_value(local, first_temporary);
                return;
            }
            self.before_write_to_local(local);
            if prefixed || !value_is_used {
                self.put_prefix_update(operator, local);
                self.push_value(local, first_temporary);
                return;
            }
            self.push_result(first_temporary, |generator, dst| {
                generator.put_postfix_update(operator, dst, local);
            });
            return;
        }
        // NB: The old value is in a temporary of its own by now.
        let value = old_value;
        let result = if prefixed || !value_is_used {
            self.put_prefix_update(operator, value);
            value
        } else {
            let dst = self.temporary();
            self.put_postfix_update(operator, dst, value);
            dst
        };
        self.store_to_target(target, value);
        self.release_temporaries_from(result.index() + 1);
        self.push_value(result, first_temporary);
    }

    fn put_prefix_update(&mut self, operator: UpdateOp, dst: Operand) {
        let arith_feedback = self.next_arith_feedback();
        match operator {
            UpdateOp::Increment => self.put(op::Increment { arith_feedback, dst }),
            UpdateOp::Decrement => self.put(op::Decrement { arith_feedback, dst }),
        }
    }

    fn put_postfix_update(&mut self, operator: UpdateOp, dst: Operand, src: Operand) {
        let arith_feedback = self.next_arith_feedback();
        match operator {
            UpdateOp::Increment => self.put(op::PostfixIncrement {
                arith_feedback,
                dst,
                src,
            }),
            UpdateOp::Decrement => self.put(op::PostfixDecrement {
                arith_feedback,
                dst,
                src,
            }),
        }
    }

    // --- Literals ---

    /// An array of the `count` values on top of the stack.
    pub(super) fn array(&mut self, count: usize) {
        let first_temporary = self.first_temporary_of_values(count);
        self.with_operands(count, |generator, elements| {
            let dst = generator.temporary_for_array(elements, first_temporary);
            if elements.is_empty() || !generator.put_primitive_array(dst, elements) {
                generator.put_new_array(dst, elements);
            }
            generator.push_value(dst, first_temporary);
        });
    }

    /// An array of nothing but numbers, booleans, nulls and holes comes with its values.
    fn put_primitive_array(&mut self, dst: Operand, elements: &[Operand]) -> bool {
        use crate::bytecode::constant_fold::*;
        let mut values = std::mem::take(&mut self.context.primitive_values);
        values.clear();
        values.reserve(elements.len());
        for &element in elements {
            let value = match self.context.constants.get(element) {
                Some(ConstantValue::Number(number)) => nanboxed_number(*number),
                Some(ConstantValue::Boolean(boolean)) => nanboxed_boolean(*boolean),
                Some(ConstantValue::Null) => nanboxed_null(),
                Some(ConstantValue::Empty) => nanboxed_empty(),
                _ => {
                    self.context.primitive_values = values;
                    return false;
                }
            };
            values.push(value);
        }
        self.put_with_destination(op::NewPrimitiveArray { dst, elements: &values });
        self.context.primitive_values = values;
        true
    }

    /// An object literal starts, with the number of plain properties in front of its first other member, or 0.
    pub(super) fn object_begin(&mut self, plain_property_count: u32) {
        // NB: InitObjectLiteralProperty has one byte for the offset.
        const _: () = assert!(MAX_TRANSITIONS_BEFORE_CONVERTING_TO_DICTIONARY <= u8::MAX as u32 + 1);
        let first_temporary = self.next_temporary();
        let dst = self.temporary();
        let can_cache_shape = (1..=MAX_TRANSITIONS_BEFORE_CONVERTING_TO_DICTIONARY).contains(&plain_property_count)
            && self.cache_counts.object_shape < UNCACHED_SITE;
        let (cache, kind) = if can_cache_shape {
            let shape_cache = self.next_object_shape_cache();
            let kind = ValKind::ObjectLiteral {
                object: dst,
                shape_cache,
                first_key: u32_from_usize(self.context.stream.object_literal_keys.len()),
                properties_left: plain_property_count,
            };
            (shape_cache, kind)
        } else {
            (u32::MAX, ValKind::Value(dst))
        };
        self.put_with_destination(op::NewObject { dst, cache });
        self.push(kind, first_temporary);
    }

    /// `name: value`, with the value and the object on top of the stack.
    pub(super) fn object_property(&mut self, key: PropertyKeyTableIndex) {
        let (value, _) = self.pop_operand();
        let stream = &mut self.context.stream;
        let object = stream.values.last_mut().expect("an object is being built");
        let dst = object.operand();
        if let ValKind::ObjectLiteral {
            shape_cache,
            first_key,
            properties_left,
            ..
        } = &mut object.kind
        {
            let shape_cache_index = *shape_cache;
            let first_key = *first_key as usize;
            *properties_left -= 1;
            let is_last = *properties_left == 0;
            // NB: A key that repeats keeps the offset it got first.
            let keys = &mut stream.object_literal_keys;
            let offset = keys[first_key..]
                .iter()
                .position(|other| other.0 == key.0)
                .unwrap_or_else(|| {
                    keys.push(key);
                    keys.len() - 1 - first_key
                });
            if is_last {
                keys.truncate(first_key);
                object.kind = ValKind::Value(dst);
            }
            self.put(op::InitObjectLiteralProperty {
                object: dst,
                property: key,
                src: value,
                shape_cache_index,
                property_offset: u32_from_usize(offset),
                is_last,
            });
        } else {
            emit_put(self, dst, PropertyKey::Named(key), value, libjs_abi::PutKind::Own);
        }
        self.release_temporaries_from(dst.index() + 1);
    }

    /// `__proto__: value`, with the value and the object on top of the stack.
    pub(super) fn object_prototype_property(&mut self) {
        let key = self.intern_property_key_text(crate::utf16::Utf16View::Ascii(b"__proto__"));
        self.object_put_by_id(key, libjs_abi::PutKind::Prototype);
    }

    /// What goes through a property key of the source, with the value and the object on top of the stack.
    pub(super) fn object_put_by_id(&mut self, key: PropertyKeyTableIndex, kind: libjs_abi::PutKind) {
        let (value, _) = self.pop_operand();
        let object = self.object_below(0);
        emit_put(self, object, PropertyKey::Named(key), value, kind);
        self.release_temporaries_from(object.index() + 1);
    }

    /// `1: value`, with the value and the object on top of the stack.
    pub(super) fn object_number_property(&mut self, key: f64, kind: libjs_abi::PutKind) {
        let (value, _) = self.pop_operand();
        let key = PropertyKey::Computed(self.context.constants.add_number(key));
        let object = self.object_below(0);
        emit_put(self, object, key, value, kind);
        self.release_temporaries_from(object.index() + 1);
    }

    /// `...value`, with the value and the object on top of the stack.
    pub(super) fn object_spread(&mut self) {
        let (src, _) = self.pop_operand();
        let object = self.object_below(0);
        self.put(op::PutBySpread { base: object, src });
        self.release_temporaries_from(object.index() + 1);
    }

    /// The object that is being built, below `distance` values on top of the stack.
    pub(super) fn object_below(&self, distance: usize) -> Operand {
        let values = &self.context.stream.values;
        values[values.len() - 1 - distance].operand()
    }

    /// The value, computed key and object are on the stack. Methods and anonymous functions take their name from the key.
    pub(super) fn object_computed_property(&mut self, kind: libjs_abi::PutKind, set_function_name: bool) {
        let (value, _) = self.pop_operand();
        let (key, _) = self.pop_operand();
        // NB: Defining an accessor names it.
        if set_function_name && kind == libjs_abi::PutKind::Own {
            self.put(op::SetFunctionName {
                function: value,
                name: key,
            });
        }
        let object = self.object_below(0);
        let key = self.property_key_of_operand(key);
        emit_put(self, object, key, value, kind);
        self.release_temporaries_from(object.index() + 1);
    }

    /// The key on top of the stack is a computed one.
    pub(super) fn object_computed_key(&mut self) {
        let (key, first_temporary) = self.pop_operand();
        if key.is_constant() {
            self.push_value(key, first_temporary);
            return;
        }
        let dst = if key.is_register() && key.index() >= first_temporary {
            key
        } else {
            self.temporary()
        };
        self.put(op::ToPrimitiveWithStringHint { dst, value: key });
        self.push_value(dst, first_temporary);
    }

    pub(super) fn value_of_regular_expression(&mut self, source_index: StringTableIndex, flags: RegExpFlags) {
        self.push_result_of(self.next_temporary(), |dst| op::NewRegExp {
            dst,
            source_index,
            flags: flags.bits().into(),
        });
    }

    /// A function object for the function at index `shared_function_data_index`.
    pub(super) fn value_of_function(&mut self, shared_function_data_index: u32, home_object: Option<Operand>) {
        self.push_result(self.next_temporary(), |generator, dst| {
            generator.put_new_function(dst, shared_function_data_index, home_object);
        });
    }

    /// A function object for the function at index `shared_function_data_index`, in `dst`.
    pub(super) fn put_new_function(
        &mut self,
        dst: Operand,
        shared_function_data_index: u32,
        home_object: Option<Operand>,
    ) {
        if let Ok(index) = u16::try_from(shared_function_data_index) {
            self.put_with_destination(op::NewFunction {
                dst,
                shared_function_data_index: index,
                home_object,
            });
        } else {
            self.put_with_destination(op::NewFunctionWide {
                dst,
                shared_function_data_index,
                home_object,
            });
        }
    }

    // --- Statements ---

    /// Whether the value of an expression statement is what the code completes with, should it be the last one.
    #[inline(always)]
    pub(super) fn tracks_completion(&self) -> bool {
        self.context.stream.completion.is_some()
    }

    #[inline(always)]
    pub(super) fn result_use(&self, noted: u32) -> ResultUse {
        match noted {
            result_use::NONE => ResultUse::Discard,
            result_use::STATEMENT if !self.tracks_completion() => ResultUse::Discard,
            result_use::TEST => ResultUse::Test,
            result_use::IF_TEST if !self.tracks_completion() => ResultUse::Test,
            // Keep a single return when leaving the scope needs cleanup or an implicit await.
            result_use::RETURN
                if self.handler().is_none()
                    && !self.context.scope.has_scope_environment()
                    && !self.is_in_async_generator_function() =>
            {
                ResultUse::Return
            }
            _ => ResultUse::Value,
        }
    }

    /// What the statement evaluated is of no use.
    #[inline(always)]
    pub(super) fn end_of_expression_statement(&mut self) {
        let value = self.pop_value();
        if let Some(completion) = self.context.stream.completion {
            self.move_value_to(completion, value.operand());
        }
        self.end_of_statement();
    }

    /// The code keeps track of the value of its last statement from here on.
    pub(super) fn begin_completion(&mut self) {
        let completion = self.held_register();
        self.context.stream.completion = Some(completion);
        self.reset_completion();
    }

    /// A statement starts whose value is `undefined` unless something in it has one.
    pub(super) fn reset_completion(&mut self) {
        if let Some(completion) = self.context.stream.completion {
            let undefined = self.context.constants.add_undefined();
            self.emit_mov(completion, undefined);
        }
    }

    /// A `finally` clause starts, whose value goes away unless it ends abruptly. Gives where the value before it is.
    pub(super) fn save_completion(&mut self) -> Option<Operand> {
        let completion = self.context.stream.completion?;
        let saved = self.held_register();
        self.emit_mov(saved, completion);
        self.reset_completion();
        Some(saved)
    }

    pub(super) fn restore_completion(&mut self, saved: Option<Operand>) {
        if let (Some(completion), Some(saved)) = (self.context.stream.completion, saved) {
            self.emit_mov(completion, saved);
        }
    }

    #[inline(always)]
    pub(super) fn end_of_statement(&mut self) {
        let stream = &mut self.context.stream;
        stream.next_temporary = stream.first_temporary;
    }

    pub(super) fn declare(
        &mut self,
        has_initializer: bool,
        kind: DeclarationKind,
        resource: Option<DisposableResourceKind>,
    ) {
        if has_initializer {
            let (value, _) = self.pop_operand();
            if let Some(hint) = resource {
                self.add_disposable_resource(value, hint);
            }
            let (target, _) = self.pop_target();
            self.store_to_target(target, value);
        } else if kind != DeclarationKind::Var {
            let (target, _) = self.pop_target();
            let undefined = self.context.constants.add_undefined();
            self.store_to_target(target, undefined);
        }
        self.end_of_statement();
    }

    pub(super) fn if_after_test(&mut self) {
        let (else_label, _) = self.branch_on_test(false);
        self.end_of_statement();
        self.context.stream.controls.push(Control::If { pending: else_label });
    }

    pub(super) fn if_else(&mut self) {
        let end = self.new_label();
        let Some(Control::If { pending }) = self.context.stream.controls.last_mut() else {
            unreachable!("an if statement is what is going on")
        };
        let else_label = core::mem::replace(pending, end);
        self.jump(end);
        self.bind_branch_label(else_label);
    }

    pub(super) fn if_end(&mut self) {
        let Some(Control::If { pending }) = self.context.stream.controls.pop() else {
            unreachable!("an if statement is what is going on")
        };
        self.bind_branch_label(pending);
    }

    pub(super) fn while_head(&mut self) {
        let head = self.new_label();
        self.context.stream.loop_depth += 1;
        self.bind_label(head);
        // NB: The test decides where a break goes, and nothing breaks out of the test.
        self.context.stream.controls.push(Control::Loop {
            continue_label: head,
            break_label: head,
            kind: LoopKind::Ordinary,
        });
    }

    pub(super) fn while_after_test(&mut self) {
        let (else_label, _) = self.branch_on_test(false);
        self.end_of_statement();
        let Some(Control::Loop { break_label, .. }) = self.context.stream.controls.last_mut() else {
            unreachable!("a loop is what is going on")
        };
        *break_label = else_label;
    }

    pub(super) fn while_end(&mut self) {
        let Some(Control::Loop {
            continue_label,
            break_label,
            ..
        }) = self.context.stream.controls.pop()
        else {
            unreachable!("a loop is what is going on")
        };
        self.jump(continue_label);
        self.context.stream.loop_depth -= 1;
        self.bind_label(break_label);
    }

    pub(super) fn do_head(&mut self) {
        let head = self.new_label();
        let continue_label = self.new_label();
        let break_label = self.new_label();
        self.context.stream.loop_depth += 1;
        self.bind_label(head);
        self.context.stream.controls.push(Control::Loop {
            continue_label,
            break_label,
            kind: LoopKind::DoWhile { head },
        });
    }

    pub(super) fn do_before_test(&mut self) {
        let Some(&Control::Loop { continue_label, .. }) = self.context.stream.controls.last() else {
            unreachable!("a loop is what is going on")
        };
        self.bind_label(continue_label);
    }

    pub(super) fn do_end(&mut self) {
        let test = self.pop_test();
        let Some(Control::Loop {
            kind: LoopKind::DoWhile { head },
            break_label,
            ..
        }) = self.context.stream.controls.pop()
        else {
            unreachable!("a do-while loop is what is going on")
        };
        self.jump_if_test(test, head);
        self.context.stream.loop_depth -= 1;
        self.end_of_statement();
        self.bind_label(break_label);
    }

    /// `break`, out of the statement that `label` names if it has one.
    pub(super) fn break_statement(&mut self, label: Option<Name>) {
        let exit = self
            .context
            .stream
            .controls
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, control)| match (control, label) {
                (Control::Loop { break_label, .. } | Control::Switch { break_label }, None) => Some(Exit::Jump {
                    depth: u32_from_usize(index),
                    target: *break_label,
                }),
                (Control::Labeled { name, break_label }, Some(label)) if *name == label => Some(Exit::Jump {
                    depth: u32_from_usize(index),
                    target: *break_label,
                }),
                _ => None,
            })
            .expect("the parser found what this leaves");
        self.emit_exit(exit, Operand::invalid());
    }

    /// `continue`, with the loop that `label` names if it has one.
    pub(super) fn continue_statement(&mut self, label: Option<Name>) {
        let controls = &self.context.stream.controls;
        let first = label.map_or(0, |label| {
            controls
                .iter()
                .rposition(|control| matches!(control, Control::Labeled { name, .. } if *name == label))
                .expect("the parser found the loop")
        });
        let loop_of = |(index, control): (usize, &Control)| match control {
            Control::Loop { continue_label, .. } => Some(Exit::Jump {
                depth: u32_from_usize(index + 1),
                target: *continue_label,
            }),
            _ => None,
        };
        let exit = if label.is_some() {
            controls.iter().enumerate().skip(first).find_map(loop_of)
        } else {
            controls.iter().enumerate().rev().find_map(loop_of)
        };
        self.emit_exit(exit.expect("the parser found the loop"), Operand::invalid());
    }

    pub(super) fn return_statement(&mut self, has_value: bool) {
        let value = if has_value {
            if self.is_in_async_generator_function() {
                self.await_value(true);
            }
            let (value, _) = self.pop_operand();
            value
        } else {
            self.context.constants.add_undefined()
        };
        self.emit_exit(Exit::Return, value);
        self.end_of_statement();
    }

    pub(super) fn throw_statement(&mut self) {
        let (src, _) = self.pop_operand();
        self.end_of_statement();
        self.put(op::Throw { src });
    }

    /// A block starts at `position`.
    pub(super) fn block_begin(&mut self, position: u32) {
        let environment = self.begin_scope(position, false);
        self.context.stream.controls.push(Control::Block { environment });
    }

    pub(super) fn block_end(&mut self) {
        self.end_disposal();
        let Some(Control::Block { environment }) = self.context.stream.controls.pop() else {
            unreachable!("a block is what is going on");
        };
        self.end_scope(environment);
    }

    /// Whether the value on top of the stack is something to write to.
    pub(super) fn is_top_value_target(&self) -> bool {
        self.context
            .stream
            .values
            .last()
            .is_some_and(|value| matches!(value.kind, ValKind::Target(_)))
    }

    #[inline(always)]
    pub(super) fn top_value_kind(&self) -> ValKind {
        self.context.stream.values.last().expect("something was evaluated").kind
    }

    pub(super) fn drop_value(&mut self) {
        self.context.stream.values.pop();
    }

    /// Whether what the value on top of the stack gets assigned to is nothing that can be written.
    pub(super) fn is_invalid_target_below_top(&self) -> bool {
        let values = &self.context.stream.values;
        values.len() >= 2 && matches!(values[values.len() - 2].kind, ValKind::Target(Target::Invalid(_)))
    }

    pub(super) fn target_of_declaration(&mut self, ident: Identifier, kind: DeclarationKind) {
        self.target_of_identifier(ident, TargetBinding::of_declaration(kind));
    }

    /// Ends the code, so that nothing comes after this but assembling it.
    pub(super) fn seal_stream(&mut self) {
        if !self.is_stream_dead() {
            let value = match self.context.stream.completion {
                Some(completion) => completion,
                None => self.context.constants.add_undefined(),
            };
            self.current_source_offset = SourceOffset::NONE;
            self.put(op::End { value });
        }
        self.context.stream.join_segments();
    }

    /// Gives the constants that are used the most the slots that instructions can name.
    fn order_constants_by_use(&mut self, constant_uses: &[u32], new_constant_indices: &mut [u32]) {
        let mut used: Vec<usize> = (0..constant_uses.len())
            .filter(|&index| constant_uses[index] != 0)
            .collect();
        used.sort_by_key(|&index| core::cmp::Reverse(constant_uses[index]));
        let mut values: Vec<Option<ConstantValue>> = core::mem::take(&mut self.context.constants.values)
            .into_iter()
            .map(Some)
            .collect();
        self.context.constants.values = used
            .iter()
            .map(|&index| {
                values[new_constant_indices[index] as usize]
                    .take()
                    .expect("each constant once")
            })
            .collect();
        for (new_index, &index) in used.iter().enumerate() {
            new_constant_indices[index] = u32_from_usize(new_index);
        }
    }

    /// Assembles what was emitted into a new block, which has `other_tables_size` bytes left: the operands that come
    /// after the registers get their place in the frame, and labels their offsets.
    pub(super) fn finish_stream(&mut self, other_tables_size: usize) -> (AssembledBytecode, SliceBlockBuilder) {
        // NB: Only code that runs in frames without a function starts without Enter, and those frames keep their
        //     private environment anyway.
        // NB: EnterWithOwnEnvironments binds the this value of sloppy functions too.
        debug_assert!(
            !self.coerces_this || self.context.stream.current.bytes.first() == Some(&(OpCode::Enter as u8)),
            "code that binds its this value runs in frames of a function"
        );
        if let Some(enter) = self.context.stream.current.bytes.first_mut()
            && *enter == OpCode::Enter as u8
        {
            if self.keeps_own_environments {
                *enter = OpCode::EnterWithOwnEnvironments as u8;
            } else if self.coerces_this {
                *enter = OpCode::EnterCoercingThis as u8;
            }
        }
        // NB: Folding leaves constants that nothing uses, and they would take up slots in every frame.
        let mut constant_uses = vec![0u32; self.context.constants.values.len()];
        let stream = &self.context.stream;
        let mut rest_parameter_uses = 0;
        for position in &stream.current.operand_positions {
            if position.operand.is_constant() {
                constant_uses[position.operand.index() as usize] += 1;
            } else if position.operand.is_argument() && Some(position.operand.index()) == stream.rest_parameter {
                rest_parameter_uses += 1;
            }
        }
        // OPTIMIZATION: A rest parameter that the code only spreads into one call needs no array: the call passes on
        //               the arguments of the frame, which nothing else writes. Every instruction that refers to the
        //               parameter has an operand for it, and CreateRestParams is one of them.
        // NB: The call makes the array after all if something can observe the spread. It is the same array for all
        //     that the function does with it only if the call runs once, which it does without a jump back.
        let rest_parameter_is_only_forwarded =
            stream.calls_with_rest_arguments == 1 && rest_parameter_uses == 2 && !stream.has_backward_jump;
        let mut used_constant_count = 0;
        let mut new_constant_indices: Vec<u32> = constant_uses
            .iter()
            .map(|&uses| {
                let new_index = used_constant_count;
                used_constant_count += u32::from(uses != 0);
                new_index
            })
            .collect();
        let mut uses = constant_uses.iter();
        self.context
            .constants
            .values
            .retain(|_| *uses.next().expect("a count per constant") != 0);
        let mut frame = FrameLayout {
            register_count: self.context.stream.temporary_count.max(Register::RESERVED_COUNT),
            local_count: self.context.scope.local_count(),
            constant_count: used_constant_count,
        };
        if frame.start_of(OperandType::Argument) + self.context.stream.number_of_arguments > FIRST_WIDE_SLOT {
            // NB: Constants that come after the slots that operands can name are wide whatever their order.
            if frame.start_of(OperandType::Constant) < FIRST_WIDE_SLOT {
                self.order_constants_by_use(&constant_uses, &mut new_constant_indices);
            }
            let context = &mut *self.context;
            let lazy_environment = context.scope.lazy_environment.as_mut();
            frame = context
                .stream
                .spill_wide_slots(frame, &new_constant_indices, lazy_environment);
        }
        let stream = &mut self.context.stream;
        let segment = &stream.current;
        let mut exception_handlers = Vec::new();
        for (index, &(start, handler)) in segment.handler_changes.iter().enumerate() {
            let end = segment
                .handler_changes
                .get(index + 1)
                .map_or(u32_from_usize(segment.bytes.len()), |change| change.0);
            if let Some(handler) = handler
                && start != end
            {
                exception_handlers.push(ExceptionHandler {
                    start_offset: start,
                    end_offset: end,
                    handler_offset: stream.labels[handler.label.0 as usize],
                    catches_exception: handler.catches,
                });
            }
        }
        let mut source_map_bytes = Vec::with_capacity(segment.source_entries.len() * 3);
        encode_source_map(
            segment.source_entries.len(),
            segment
                .source_entries
                .iter()
                .map(|&(bytecode_offset, source_offset)| SourceOffsetEntry {
                    bytecode_offset,
                    source_offset,
                }),
            &mut source_map_bytes,
        );
        // SAFETY: The slices and the block end up in an ExecutableData, which drops the slices first.
        let mut block = unsafe {
            SliceBlock::builder(
                SliceBlock::room_for::<u8>(segment.bytes.len())
                    + SliceBlock::room_for::<u8>(source_map_bytes.len())
                    + other_tables_size,
            )
        };
        let mut bytecode = block.copy_of_slice(&segment.bytes);
        for position in &segment.operand_positions {
            let slot = frame.slot_of(position.operand, &new_constant_indices);
            bytecode[position.offset as usize] =
                u8::try_from(slot).expect("frame slots that instructions name fit in 8 bits");
        }
        for &position in &segment.label_positions {
            let bytes = &mut bytecode[position as usize..position as usize + 4];
            let label = u32::from_ne_bytes((&*bytes).try_into().expect("a label is four bytes"));
            bytes.copy_from_slice(&stream.labels[label as usize].to_ne_bytes());
        }
        let source_map = block.copy_of_slice(&source_map_bytes);
        let assembled = AssembledBytecode {
            bytecode,
            strict_ranges: segment.strict_ranges.as_slice().into(),
            source_map,
            binding_names: segment.binding_names.as_slice().into(),
            exception_handlers: exception_handlers.into_boxed_slice(),
            number_of_registers: frame.register_count,
            number_of_arguments: stream.number_of_arguments,
            rest_parameter_is_only_forwarded,
        };
        (assembled, block)
    }
}
