/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Inlining calls whose call feedback saw a single callee, and constructs
//! of a single base constructor.
//!
//! An inlined callee's frame is virtual: its slots are SSA values in its own
//! abstract frame, and its blocks are built into the caller's graph by a
//! nested walk over its bytecode. The frame becomes real whenever the runtime
//! can observe it. Exits describe it in their frame state chain and the
//! runtime materializes it. Slow paths and calls that are not inlined take
//! their operands as values and run in the frames of the inlined calls,
//! which the runtime publishes from their frame state (see
//! `SiteKind::Publish`) and compiled code pops again; calls that can, run
//! without them (see `Op::CallDirect`). The handlers of an inlined callee
//! are not built: an exception one of them catches leaves compiled code,
//! and the interpreter runs the handler in the callee's materialized frame.
//!
//! Returns jump to a continuation block in the caller, where the call's
//! result is the phi of the returned values.
//!
//! An inlined construct allocates `this` as an `AllocateObject` of the shape
//! the constructor's construct gives it, after checking that the
//! constructor's "prototype" still holds the prototype it had, and its
//! result is `this` (its returns return nothing else). Materialized frames
//! of inlined constructs are construct frames, which return `this`.

use super::AbstractFrame;
use super::Flow;
use super::Function;
use super::GraphBuilder;
use super::SlotState;
use super::arguments;
use crate::CompileFailure;
use crate::builder::Handling;
use crate::builder::handling;
use crate::bytecode::ACCUMULATOR_REGISTER;
use crate::bytecode::Instruction;
use crate::bytecode::OpCode;
use crate::bytecode::Operand;
use crate::bytecode::SlotKind;
use crate::bytecode::THIS_VALUE_REGISTER;
use crate::code::ExitKind;
use crate::code::Repr;
use crate::code::ResumeMode;
use crate::ir::Block;
use crate::ir::BlockId;
use crate::ir::BranchCondition;
use crate::ir::CALLEE_SLOT;
use crate::ir::FrameField;
use crate::ir::FrameState;
use crate::ir::FrameStateId;
use crate::ir::GenericCall;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::ShapeCheck;
use crate::ir::value;
use crate::snapshot::CallFeedbackSnapshot;
use crate::snapshot::CellId;
use crate::snapshot::ConstructTarget;
use crate::snapshot::Forwarding;
use crate::snapshot::Intrinsic;
use crate::snapshot::NativeCallTarget;
use crate::snapshot::PropertyCacheEntryType;
use crate::snapshot::Snapshot;
use crate::snapshot::SuperConstructTarget;
use crate::snapshot::call_feedback_flags;
use ak::Zone;
use ak::ZoneBitSet;
use ak::ZoneVec;

/// How an inlined callee was called.
#[derive(Debug, Clone)]
pub(super) struct InlineCall<'a> {
    /// The caller's frame state at the call: resuming after it, with the
    /// result in `dst`. Every frame state inside the callee chains to it.
    pub caller_frame_state: FrameStateId,
    /// The caller's abstract frame at the call.
    pub caller_frame: AbstractFrame<'a>,
    /// For a call of a closure of the callee's function: the closure, whose
    /// environments the callee's frame has, and which its materialized
    /// frames run.
    pub closure: Option<NodeId>,
    /// For an inlined builtin that calls its first argument back: what the
    /// call site's feedback saw that argument be, as the feedback of a call
    /// site whose single callee it is (see `forwarded_callback()`).
    pub callback: Option<CallFeedbackSnapshot>,
    /// The callee's `this`, or the empty value if it never reads it.
    pub this: NodeId,
    pub passed_argument_count: u32,
    /// Whether this call must preserve arguments for legacy `arguments`.
    pub has_legacy_arguments: bool,
    /// For callees with legacy `arguments`: the values the call passes beyond
    /// the arguments the callee's bytecode reads (see
    /// `legacy_argument_values()`).
    pub untracked_arguments: ZoneVec<'a, NodeId>,
    /// Where returns continue, once the first one is built.
    pub continuation: Option<BlockId>,
    /// The values returned, one per predecessor of the continuation, with
    /// what was known at each return.
    pub returns: ZoneVec<'a, NodeId>,
    /// The shapes every return knew objects have (see
    /// `AbstractFrame::fresh_shapes`), once the first return is built.
    pub return_fresh_shapes: Option<ZoneVec<'a, (NodeId, CellId)>>,
    /// Whether other code ran before some return (see `AbstractFrame::other_code_ran`).
    pub other_code_ran: bool,
    /// Interpreter stack bytes of this callee's frame and those of the
    /// inlined calls it is in.
    pub frame_bytes: u64,
    /// For a construct, whose result is `this`: what it does. `this` of a
    /// derived constructor starts empty, and super() binds it.
    pub construct: Option<ConstructTarget>,
    /// The new target of a construct.
    pub new_target: Option<CellId>,
}

impl InlineCall<'_> {
    /// What the call does if it is a construct of a base constructor.
    pub fn base_construct(&self) -> Option<ConstructTarget> {
        self.construct.filter(|construct| construct.super_constructor.is_none())
    }

    /// What the call does if it is a construct of a derived constructor.
    pub fn derived_construct(&self) -> Option<ConstructTarget> {
        self.construct.filter(|construct| construct.super_constructor.is_some())
    }
}

/// A builtin a call site that saw several callees saw, as
/// `try_inline_callee_cases()` calls it.
#[derive(Clone, Copy)]
struct FeedbackBuiltin {
    target: CellId,
    bits: u64,
    intrinsic: Intrinsic,
}

/// How many functions a call whose callee is a phi of function constants may
/// switch on (see `GraphBuilder::try_inline_callee_cases()`).
const MAX_CALLEE_CASES: usize = 4;

/// Whether the callee can be built as an inlined call: its frame must not be
/// needed in memory outside generic nodes, its environments must stay those
/// of its function object, it must be fully compilable, and its exception
/// handlers must never have caught anything.
fn can_inline(callee: &Function<'_>, virtual_arguments: bool, derived_construct: bool) -> bool {
    if !callee.written_constants.is_empty() {
        return false;
    }
    // NB: An inlined callee has no frame for an environment of its own, so its code must never have got to where it
    //     creates one. What comes after that, which is all that changes the running environment, is never built.
    let mut creates_environment = false;
    for instruction in callee.instructions {
        if instruction.instruction.opcode() == OpCode::CreateFunctionEnvironment {
            if super::has_run(callee.snapshot, callee.executable, instruction) {
                return false;
            }
            creates_environment = true;
        }
    }
    callee.instructions.iter().all(|instruction| {
        let opcode = instruction.instruction.opcode();
        if creates_environment
            && matches!(
                opcode,
                OpCode::CreateFunctionEnvironment | OpCode::SetLexicalEnvironment | OpCode::CreateLexicalEnvironment
            )
        {
            return true;
        }
        // NB: An arguments object the callee never creates reads no frame (see `arguments`).
        if virtual_arguments && arguments::can_create_virtual_arguments(callee, &instruction.instruction) {
            return true;
        }
        // NB: Handlers of inlined callees are never built. An exception they catch leaves compiled code, and the
        //     interpreter runs the handler in the callee's materialized frame (see `translate::leave()` in the
        //     runtime). A handler that caught before would make the code leave again and again.
        if opcode == OpCode::Catch {
            return !super::has_run(callee.snapshot, callee.executable, instruction);
        }
        // NB: An inlined callee reads what its call passed for constant indices (see `try_build_argument()`).
        if opcode == OpCode::GetArgument {
            return virtual_arguments && arguments::has_constant_index(callee, &instruction.instruction);
        }
        let reads_frame_fields = matches!(
            opcode,
            OpCode::GetLexicalEnvironment
                | OpCode::SetLexicalEnvironment
                | OpCode::CreateLexicalEnvironment
                | OpCode::CreateVariableEnvironment
                | OpCode::EnterObjectEnvironment
                | OpCode::LeavePrivateEnvironment
                | OpCode::EnterWithOwnEnvironments
                | OpCode::CreateArguments
                | OpCode::CreateRestParams
                | OpCode::CallWithRestArguments
                | OpCode::CallDirectEval
                | OpCode::CallDirectEvalWithArgumentArray
                | OpCode::Debugger
                // NB: These read the function, the this value or the new target of the running frame, which is the
                //     caller's while an inlined callee runs (see `function_with_frame_as_this_environment()` in the
                //     runtime).
                | OpCode::SuperCallWithArgumentArray
        ) || (!derived_construct
            && matches!(
                opcode,
                OpCode::GetSuperConstructor
                    | OpCode::SuperCall
                    | OpCode::SuperCallWithForwardedArguments
                    | OpCode::BindThisFromSuperCall
            ));
        // NB: The new target of a callee with its own new.target is known (see `try_build_new_target()`).
        let unknown_new_target = opcode == OpCode::GetNewTarget
            && !callee
                .executable
                .function
                .is_some_and(|function| function.has_own_new_target);
        // NB: The base of `super` property access is built from the callee's home object (see
        //     `try_build_resolve_super_base()`).
        let unknown_super_base = opcode == OpCode::ResolveSuperBase
            && callee
                .executable
                .function
                .is_none_or(|function| function.super_base.is_none());
        !reads_frame_fields
            && !unknown_super_base
            && !unknown_new_target
            && !matches!(handling(opcode), Handling::Unsupported(_))
    })
}

/// Whether every return of `callee` returns a constant that is no object, or
/// `this`: then an inlined construct of it always results in `this`.
fn returns_no_object(callee: &Function<'_>) -> bool {
    callee
        .instructions
        .iter()
        .all(|instruction| match instruction.instruction {
            Instruction::Return { value } => {
                value.raw() == THIS_VALUE_REGISTER
                    || match callee.layout.slot_kind(value) {
                        SlotKind::Constant(index) => callee.snapshot[callee.executable.constants]
                            .get(index as usize)
                            .is_some_and(|constant| value::tag(*constant) != value::OBJECT_TAG),
                        _ => false,
                    }
            }
            _ => true,
        })
}

/// Whether every path through the derived constructor `callee` calls
/// super() exactly once before anything else reads `this` or the frame
/// returns, and every return returns undefined (or, right after super(),
/// what super() returned, like default derived constructors): then the
/// super() of an inlined construct of it (see
/// `GraphBuilder::try_inline_super_call()`) always binds `this` while it is
/// empty, and the result of the construct is always `this`. Its frames
/// materialized before super() run it in the interpreter, and those
/// materialized after super() return their this value (see
/// `ExecutionContext::caller_is_construct` in the runtime).
///
/// A constructor with exception handlers never qualifies: a handler that
/// catches what super() or its arguments throw runs in the materialized
/// frame and can return while `this` is still empty, and nothing checks the
/// value such a frame returns.
fn calls_super_once_before_returning(callee: &Function<'_>, work: &Zone) -> bool {
    if callee
        .instructions
        .iter()
        .any(|instruction| instruction.instruction.opcode() == OpCode::Catch)
    {
        return false;
    }
    let mut jump_targets = ZoneVec::new_in(work);
    for instruction in callee.instructions {
        instruction
            .instruction
            .for_each_jump_target(|target| jump_targets.push(target.0));
    }
    let mut super_call_result = None;
    let mut bound_this_at = None;
    let mut result_is_this = false;
    for instruction in callee.instructions {
        let opcode = instruction.instruction.opcode();
        if jump_targets.contains(&instruction.pc) {
            result_is_this = false;
        }
        let called_super = super_call_result.is_some();
        if bound_this_at.is_none() {
            // NB: The instructions up to the BindThisFromSuperCall run once, one after the other.
            match instruction.instruction {
                Instruction::SuperCall { dst, .. } | Instruction::SuperCallWithForwardedArguments { dst, .. }
                    if !called_super =>
                {
                    super_call_result = Some(dst);
                    continue;
                }
                _ => {}
            }
            match instruction.instruction {
                Instruction::BindThisFromSuperCall {
                    result,
                    initializes_instance_elements: false,
                } if Some(result) == super_call_result => {
                    bound_this_at = Some(instruction.pc);
                    result_is_this = true;
                    continue;
                }
                _ => {}
            }
            match opcode {
                OpCode::GetSuperConstructor => {}
                OpCode::SuperCall
                | OpCode::SuperCallWithForwardedArguments
                | OpCode::BindThisFromSuperCall
                | OpCode::ResolveThisBinding
                | OpCode::CreateArguments => return false,
                _ if instruction.instruction.opcode().is_terminator() => return false,
                _ => {}
            }
            continue;
        }
        // NB: What super() returned is `this`.
        let returns_undefined_or_this = |value: Operand| match callee.layout.slot_kind(value) {
            SlotKind::Constant(index) => {
                callee.snapshot[callee.executable.constants].get(index as usize) == Some(&value::UNDEFINED)
            }
            _ => result_is_this && Some(value) == super_call_result,
        };
        match instruction.instruction {
            Instruction::Return { value } | Instruction::End { value } if !returns_undefined_or_this(value) => {
                return false;
            }
            // NB: The fields of the class leave what super() returned where it is.
            Instruction::AddPrivateMethods { .. } | Instruction::DefineField { .. } => {}
            Instruction::CallFieldInitializer { dst, .. } if Some(dst) != super_call_result => {}
            _ => result_is_this = false,
        }
        if matches!(
            opcode,
            OpCode::GetSuperConstructor
                | OpCode::SuperCall
                | OpCode::SuperCallWithForwardedArguments
                | OpCode::BindThisFromSuperCall
                | OpCode::CreateArguments
        ) {
            return false;
        }
    }
    bound_this_at.is_some_and(|bound_this_at| jump_targets.iter().all(|target| *target > bound_this_at))
}

/// Where the `this` value or an argument of an inlined call comes from.
#[derive(Debug, Clone, Copy)]
pub(super) enum InlineValue {
    Operand(Operand),
    Constant(u64),
    /// A value the code has, like an argument of an inlined callee.
    Node(NodeId),
}

/// What an inlined call does (see `GraphBuilder::inlinable_callee()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InlinedCallKind {
    Call,
    /// A construct of a base constructor.
    Construct,
    /// A construct of a derived constructor, whose super() is inlined too.
    DerivedConstruct,
}

/// A callee that `GraphBuilder::inline_call()` may inline (see
/// `GraphBuilder::inlinable_callee()`).
struct InlinableCallee<'a> {
    executable: &'a crate::snapshot::ExecutableSnapshot,
    function: Function<'a>,
    has_legacy_arguments: bool,
}

/// Where an inlined call gets its arguments.
enum ArgumentSource {
    /// The operands of the Call instruction.
    Call,
    /// Values forwarded by the callee of the Call instruction.
    Forwarded,
    /// The running frame's arguments. Check their count even when expecting none.
    Frame,
}

/// A call to inline.
struct InlinedCallSite<'a> {
    /// The snapshot index of the callee's executable.
    index: u32,
    /// The operand holding the function value checked to be the callee, or
    /// `None` if the caller checked the callee itself...
    callee: Option<Operand>,
    /// ...if it is not the inlined function itself (a bound function).
    expected_callee: Option<CellId>,
    this: InlineValue,
    arguments: ZoneVec<'a, InlineValue>,
    passed_argument_count: u32,
    argument_source: ArgumentSource,
    dst: Operand,
    /// For a `CallConstruct`: what its construct does.
    construct: Option<ConstructTarget>,
    /// The new target of a construct, if it is not the callee: the derived
    /// constructor whose super() constructs with the callee.
    new_target: Option<CellId>,
    /// The closure called, if the callee is a closure of the inlined
    /// executable's function rather than that function itself...
    closure: Option<NodeId>,
    /// ...and whether to check that it is one.
    check_closure: bool,
    /// For a builtin: the callbacks the call site passed it.
    callback: Option<CallFeedbackSnapshot>,
}

impl<'a> InlinedCallSite<'a> {
    /// A call of snapshot executable `index` through
    /// `Function.prototype.call` with `arguments`, whose first is `this`, with its list in `work`.
    fn through_call(index: u32, arguments: &[Operand], argument_count: u32, dst: Operand, work: &'a Zone) -> Self {
        let this = arguments
            .first()
            .map_or(InlineValue::Constant(value::UNDEFINED), |this| {
                InlineValue::Operand(*this)
            });
        Self::forwarded(
            index,
            this,
            ZoneVec::from_iter_in(arguments.iter().skip(1).copied().map(InlineValue::Operand), work),
            argument_count.saturating_sub(1),
            dst,
        )
    }

    /// A call of snapshot executable `index` that gets other arguments than
    /// the `Call` instruction's.
    fn forwarded(index: u32, this: InlineValue, arguments: ZoneVec<'a, InlineValue>, count: u32, dst: Operand) -> Self {
        Self {
            argument_source: ArgumentSource::Forwarded,
            ..Self::new(index, this, arguments, count, dst)
        }
    }

    /// A call of snapshot executable `index` with `this` and `arguments`,
    /// into `dst`, which checks no callee and forwards nothing.
    fn new(
        index: u32,
        this: InlineValue,
        arguments: ZoneVec<'a, InlineValue>,
        passed_argument_count: u32,
        dst: Operand,
    ) -> Self {
        Self {
            index,
            callee: None,
            expected_callee: None,
            this,
            arguments,
            passed_argument_count,
            argument_source: ArgumentSource::Call,
            dst,
            construct: None,
            new_target: None,
            closure: None,
            check_closure: false,
            callback: None,
        }
    }
}

impl<'a, 'z> GraphBuilder<'a, 'z> {
    pub(super) fn boxed_object(&self, cell: CellId) -> u64 {
        crate::codegen::cell_encoding(self.runtime).value_of(cell, u64::from(value::OBJECT_TAG) << 48)
    }

    /// The values of `operands`, as arguments of an inlined call.
    fn inline_operands(&self, operands: &[Operand]) -> ZoneVec<'a, InlineValue> {
        ZoneVec::from_iter_in(operands.iter().copied().map(InlineValue::Operand), self.work)
    }

    /// A frame state of the function being walked at its current
    /// instruction, resuming with `mode`, for the slots in `live`: every one
    /// is listed, with its value or as held by
    /// frame memory. The destination of a `ResumeAfter` has the value it had
    /// before the instruction, which is what the frame needs if the
    /// instruction did not write it (see `ir::FrameState`).
    pub(super) fn new_frame_state(&self, live: &ZoneBitSet<'_>, mode: ResumeMode) -> FrameState<'z> {
        let function = &self.function;
        let layout = function.layout;
        let mut in_frame = ZoneVec::new_in(self.graph.zone);
        // Virtual frames need a value for every live slot except the exception register.
        // Leave room for the closure and any arguments beyond the tracked slots too.
        let capacity = function.inline.as_ref().map_or(0, |call| {
            live.count() + usize::from(call.closure.is_some()) + call.untracked_arguments.len()
        });
        let mut values = ZoneVec::with_capacity_in(capacity, self.graph.zone);
        let exception = layout.tracked_index(Operand::from_raw(crate::bytecode::EXCEPTION_REGISTER));
        for slot in live.iter() {
            let SlotState { node, in_sync } = self.frame.slots[slot];
            if in_sync && !function.is_virtual() {
                // NB: Exits never clear the reserved registers, which frames keep.
                if slot >= crate::bytecode::RESERVED_REGISTER_COUNT as usize {
                    in_frame.push(layout.operand_for_tracked_index(slot).raw());
                }
            } else if Some(slot) != exception {
                // Only the runtime writes the exception register when a handler catches an exception.
                values.push((layout.operand_for_tracked_index(slot).raw(), node));
            }
        }
        // An inlined call's legacy `arguments` also shows arguments that are not live here.
        for (operand, node) in self.legacy_argument_values() {
            let argument = operand - layout.arguments_base();
            if argument >= layout.number_of_arguments
                || !live.contains((layout.registers_and_locals_count + argument) as usize)
            {
                values.push((operand, node));
            }
        }
        if let Some(closure) = function.inline.as_ref().and_then(|call| call.closure) {
            values.push((CALLEE_SLOT, closure));
        }
        FrameState {
            executable: self.function.index,
            pc: self.function.pc,
            mode,
            values,
            in_frame,
            parent: self.parent_frame_state(),
            passed_argument_count: None,
            legacy_arguments: self.legacy_argument_slots(),
        }
    }

    /// The frame state after the instruction being built, which wrote
    /// `dst` (`Operand::INVALID` if nothing), for the slots live after it.
    pub(super) fn resume_after_frame_state(&mut self, dst: u32) -> FrameStateId {
        let live = self.live_out(self.function.instruction_index);
        let frame_state = self.new_frame_state(&live, ResumeMode::ResumeAfter { dst });
        self.release_slot_set(live);
        self.graph.add_frame_state(frame_state)
    }

    /// Like `resume_after_frame_state()`, for an instruction that writes the slots `outputs` to the frame where it
    /// does not continue: the frame state lists them as held by the frame. Frames of inlined calls have no slots in
    /// sync to say so. Code compiled for a debugger lists them with their
    /// old values as well (see `FrameState::in_frame`).
    pub(super) fn resume_after_frame_state_with_outputs_in_frame(
        &mut self,
        dst: u32,
        outputs: &[usize],
    ) -> FrameStateId {
        let live = self.live_out(self.function.instruction_index);
        let mut frame_state = self.new_frame_state(&live, ResumeMode::ResumeAfter { dst });
        for slot in outputs.iter().copied().filter(|slot| live.contains(*slot)) {
            let operand = self.function.layout.operand_for_tracked_index(slot).raw();
            // NB: Exits never clear the reserved registers, which frames keep.
            let is_reserved = slot < crate::bytecode::RESERVED_REGISTER_COUNT as usize;
            if is_reserved || !self.snapshot.options.is_debuggable {
                frame_state.values.retain(|(listed, _)| *listed != operand);
            }
            if !is_reserved && let Err(position) = frame_state.in_frame.binary_search(&operand) {
                frame_state.in_frame.insert(position, operand);
            }
        }
        self.release_slot_set(live);
        self.graph.add_frame_state(frame_state)
    }

    /// For an inlined callee with legacy `arguments`: the values of
    /// all its passed arguments, which its legacy `arguments` shows. Those
    /// its bytecode reads are its frame's, the others the values the call
    /// passed.
    fn legacy_argument_values(&self) -> impl Iterator<Item = (u32, NodeId)> + '_ {
        let function = &self.function;
        let call = function.inline.as_ref().filter(|_| function.has_legacy_arguments());
        let layout = function.layout;
        let tracked = call
            .map_or(0..0, |_| 0..layout.number_of_arguments)
            .map(move |argument| {
                let slot = (layout.registers_and_locals_count + argument) as usize;
                (layout.arguments_base() + argument, self.frame.slots[slot].node)
            });
        let untracked = call.into_iter().flat_map(move |call| {
            (layout.number_of_arguments..)
                .zip(&call.untracked_arguments)
                .map(move |(argument, node)| (layout.arguments_base() + argument, *node))
        });
        tracked.chain(untracked)
    }

    /// Ends the instruction at `instruction_index` just built (with the
    /// instructions it built as well), whose nodes are those from
    /// `first_node` on, with an `AssumeLegacyArgumentsUnread` if code that
    /// some of its nodes run may read the legacy `arguments` of the frames of
    /// the inlined calls it is in. Its frame state resumes at the next
    /// instruction.
    pub(super) fn guard_legacy_arguments(&mut self, instruction_index: usize, first_node: usize) {
        let Some(parent) = self.parent_frame_state() else {
            return;
        };
        let has_legacy_arguments = self.function.has_legacy_arguments()
            || self
                .graph
                .frame_state_chain(parent)
                .any(|id| !self.graph.frame_state(id).legacy_arguments.is_empty());
        if !has_legacy_arguments {
            return;
        }
        let function_index = self.function.index;
        let graph = &self.graph;
        let nodes = ZoneVec::from_iter_in(
            (first_node..graph.nodes.len())
                .map(|index| NodeId(index as u32))
                .filter(|node| {
                    let data = graph.node(*node);
                    // NB: Nodes of the calls the instruction inlined run in frames
                    //     of their own, after which those calls guard themselves.
                    data.op.properties().runs_code
                        && data.frame_state.is_some_and(|frame_state| {
                            let innermost = graph.frame_state(frame_state);
                            innermost.executable == function_index && innermost.parent == Some(parent)
                        })
                }),
            graph.zone,
        );
        if nodes.is_empty() {
            return;
        }
        let last = instruction_index + self.function.skipped_instructions;
        let live = self.live_out(last);
        let frame_state = FrameState {
            pc: self.function.instructions[last].next_pc(),
            ..self.new_frame_state(&live, ResumeMode::ResumeAt)
        };
        self.release_slot_set(live);
        let frame_state = self.graph.add_frame_state(frame_state);
        let guard = self.emit(Op::AssumeLegacyArgumentsUnread, &[], None);
        self.graph.nodes[guard.index()].frame_state = Some(frame_state);
        self.graph.legacy_arguments_guards.push((guard, nodes));
    }

    fn legacy_argument_slots(&self) -> core::ops::Range<u32> {
        let function = &self.function;
        let Some(call) = function.inline.as_ref().filter(|_| function.has_legacy_arguments()) else {
            return 0..0;
        };
        let layout = function.layout;
        let count = layout.number_of_arguments + call.untracked_arguments.len() as u32;
        layout.arguments_base()..layout.arguments_base() + count
    }

    /// The parent of frame states of the function being walked.
    pub(super) fn parent_frame_state(&self) -> Option<FrameStateId> {
        self.function.inline.as_ref().map(|call| call.caller_frame_state)
    }

    /// Makes compiled code check at entry that the interpreter stack has room
    /// for a frame of `bytes` that a call pushes on top of the frames of the
    /// inlined calls it is in, so the call need not check.
    pub(super) fn reserve_call_frame(&mut self, bytes: u64) {
        let frame_bytes = self.function.inline.as_ref().map_or(0, |call| call.frame_bytes) + bytes;
        self.graph.materialized_frame_bytes = self.graph.materialized_frame_bytes.max(frame_bytes);
    }

    /// Decides what a generic call may assume of its callee (see `GenericCall`), which its
    /// `Generic` and `CallSlowPath` nodes carry: embeds the native function it
    /// calls (or constructs) directly and reserves the frame it calls it in
    /// (see `CallFeedbackSnapshot::native_call_of_generic_call()`), and embeds
    /// the builtin a call makes the call of itself.
    pub(super) fn prepare_generic_call(&mut self, instruction: &Instruction) {
        let (Instruction::Call {
            call_feedback,
            argument_count,
            ..
        }
        | Instruction::CallWithRestArguments {
            call_feedback,
            argument_count,
            ..
        }
        | Instruction::CallConstruct {
            call_feedback,
            argument_count,
            ..
        }) = instruction
        else {
            return;
        };
        let feedback = self.call_feedback(*call_feedback);
        // NB: A construct constructs nothing through `call`, and makes no call
        //     of the builtins that forward calls.
        let is_construct = matches!(instruction, Instruction::CallConstruct { .. });
        // A call spreading a rest parameter has no fixed argument count for a native frame.
        let spreads_rest = matches!(instruction, Instruction::CallWithRestArguments { .. });
        let call = GenericCall {
            native: feedback
                .filter(|_| !spreads_rest)
                .and_then(|feedback| feedback.native_call_of_generic_call(self.snapshot))
                .filter(|(_, call_function)| !is_construct || call_function.is_none()),
            intrinsic: feedback
                .filter(|_| !is_construct)
                .and_then(|feedback| feedback.monomorphic_intrinsic())
                .filter(|(_, intrinsic)| {
                    matches!(
                        intrinsic,
                        Intrinsic::FunctionPrototypeCall
                            | Intrinsic::FunctionPrototypeApply
                            | Intrinsic::ReflectApply
                            | Intrinsic::ReflectConstruct
                    )
                }),
        };
        if spreads_rest && !matches!(call.intrinsic, Some((_, Intrinsic::FunctionPrototypeCall))) {
            return;
        }
        let index = u32::try_from(self.graph.generic_calls.len()).expect("call count fits in u32");
        self.graph.generic_calls.push(call);
        self.function.generic_call = Some(index);
        if let Some((function, _)) = call.intrinsic {
            self.embed(function);
        }
        let Some((native, call_function)) = call.native else {
            return;
        };
        // NB: Through `call`, the native function gets the arguments but the first.
        let count = if call_function.is_some() {
            argument_count.saturating_sub(1)
        } else {
            *argument_count
        };
        let slots_offset = u64::from(self.runtime.offsets.execution_context_slots);
        self.reserve_call_frame(slots_offset + 8 * u64::from(count));
        self.embed(native.function);
        self.embed(native.realm);
        // NB: A call of a function of another realm makes this code's realm current again when it returns.
        self.embed(self.runtime.realm);
        if let Some(call_function) = call_function {
            self.embed(call_function);
        }
    }

    /// For a generic node of an instruction with `opcode`: what it may
    /// assume of its callee, if it is the call being built (see `prepare_generic_call()`).
    pub(super) fn generic_call_of(&self, opcode: OpCode) -> Option<u32> {
        matches!(
            opcode,
            OpCode::Call | OpCode::CallConstruct | OpCode::CallWithRestArguments
        )
        .then_some(self.function.generic_call)
        .flatten()
    }

    /// Whether a call can take the values of its operands `inputs` as inputs
    /// at all: not if one is the arguments object the code never created,
    /// which only exists once read from the frame.
    pub(super) fn call_operands_are_values(&self, inputs: &[Operand]) -> bool {
        !inputs.iter().any(|operand| self.holds_virtual_arguments(*operand))
    }

    /// Builds a `Call` whose feedback saw a single callee that JIT code can
    /// call directly as a `CallDirect` node (or a `CallNative` node for
    /// native functions), or returns `None` if it did not.
    pub(super) fn try_direct_call(&mut self, instruction: &Instruction) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            dst,
            call_feedback,
            argument_count,
            callee,
            this_value,
            arguments,
            ..
        } = instruction
        else {
            return Ok(None);
        };
        let Some(feedback) = self.call_feedback(*call_feedback) else {
            return Ok(None);
        };
        if let Some(native) = feedback.native_call.filter(|native| native.entry.is_some()) {
            if let Some(descriptor) = native.direct_getter
                && arguments.is_empty()
                && self.call_operands_are_values(&[*callee, *this_value])
                && self.may_speculate(ExitKind::BadCallTarget)
                && self.may_speculate(ExitKind::NotObject)
                && self.may_speculate(ExitKind::SlowPath)
            {
                self.check_callee(*callee, native.function)?;
                let receiver = self.read(*this_value)?;
                let object = self.check_object(receiver);
                let result = self.build_direct_getter(object, native.function, descriptor);
                self.write(*dst, result)?;
                return Ok(Some(Flow::Continue));
            }
            // NB: Native calls take the callee, the `this` value and the
            //     arguments as inputs like direct calls do.
            let mut inputs = ZoneVec::with_capacity_in(arguments.len() + 2, self.work);
            inputs.extend([*callee, *this_value]);
            inputs.extend(arguments.iter().copied());
            return self.build_native_call(instruction, native, inputs, *argument_count);
        }
        if let Some((function, Intrinsic::FunctionPrototypeApply | Intrinsic::ReflectApply)) =
            feedback.monomorphic_intrinsic()
        {
            // NB: The generic call checks for this function before copying packed elements.
            self.embed(function);
            return Ok(None);
        }
        if let Some(function) = feedback.function_prototype_call_target() {
            if let Some(flow) = self.try_native_call_through_call(instruction, function, &feedback)? {
                return Ok(Some(flow));
            }
            // NB: The generic call compares its callee with it.
            self.embed(function);
            return Ok(None);
        }
        let Some(target) = self.snapshot.optional(feedback.direct_call) else {
            return self.try_direct_call_of_constant(instruction);
        };
        // NB: The index of an environment template is one in the list of the
        //     executable whose feedback has the target. That of a call of the
        //     callback of an inlined builtin is the builtin's call site.
        if target.environment.is_some() && self.callback_call_feedback(*call_feedback).is_some() {
            return Ok(None);
        }
        self.build_direct_call(instruction, target)
    }

    /// Builds a `CallConstruct` whose feedback saw a single native
    /// constructor that JIT code can construct directly as a `CallNative`
    /// node, which calls the construct entry of the site's native callee
    /// (see `NativeCallTarget`), or returns `None` if it did not.
    pub(super) fn try_native_construct(&mut self, instruction: &Instruction) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::CallConstruct {
            call_feedback,
            argument_count,
            callee,
            arguments,
            ..
        } = instruction
        else {
            return Ok(None);
        };
        let Some(native) = self
            .call_feedback(*call_feedback)
            .and_then(|feedback| feedback.native_call)
            .filter(|native| native.entry.is_some())
        else {
            return Ok(None);
        };
        // NB: A native construct takes the callee and the arguments as
        //     inputs, without a `this` value.
        let mut inputs = ZoneVec::with_capacity_in(arguments.len() + 1, self.work);
        inputs.push(*callee);
        inputs.extend(arguments.iter().copied());
        self.build_native_call(instruction, native, inputs, *argument_count)
    }

    /// Builds the `Call` or `CallConstruct` instruction as a `CallNative`
    /// node that calls `native` at its entry, with the operands `inputs`.
    fn build_native_call(
        &mut self,
        instruction: &Instruction,
        native: NativeCallTarget,
        mut inputs: ZoneVec<'_, Operand>,
        argument_count: u32,
    ) -> Result<Option<Flow>, CompileFailure> {
        let Handling::Generic(info) = handling(instruction.opcode()) else {
            unreachable!("calls are generic instructions");
        };
        // NB: Calls without the frames of the inlined calls they are in check their callee (see
        //     `check_call_without_frames_target()`), and are generic where those checks exited before.
        let without_frames = self.inlined_frame_bytes_of_call(&inputs);
        if without_frames.is_some() && !self.may_speculate(ExitKind::BadCallTarget) {
            return Ok(None);
        }
        let slots_offset = u64::from(self.runtime.offsets.execution_context_slots);
        self.reserve_call_frame(slots_offset + 8 * u64::from(argument_count));
        self.embed(native.function);
        self.embed(native.realm);
        // NB: A call of a function of another realm makes this code's realm current again when it returns.
        self.embed(self.runtime.realm);
        let target = self.native_call_target(native);
        if let Some(inlined_frame_bytes) = without_frames {
            self.check_callee(inputs[0], native.function)?;
            let op = Op::CallNative {
                executable: self.function.index,
                pc: self.function.pc,
                inlined_frame_bytes,
                stores_operands: false,
                through_call: false,
                target,
            };
            return self
                .build_call_without_inlined_frames(instruction, op, &inputs)
                .map(Some);
        }
        if !self.call_operands_are_values(&inputs) {
            inputs.clear();
        }
        let op = Op::CallNative {
            executable: self.function.index,
            pc: self.function.pc,
            inlined_frame_bytes: 0,
            stores_operands: self.function.is_virtual() && !inputs.is_empty(),
            through_call: false,
            target,
        };
        self.build_generic_node_with_inputs(instruction, info, op, &inputs, None)
            .map(Some)
    }

    /// Builds a `Call` of `Function.prototype.call`, the function
    /// `call_function`, whose feedback saw it forward every call to a single
    /// native function that JIT code can call directly, as a `CallNative`
    /// node that calls that function itself, with the arguments shifted
    /// like `call` shifts them, or returns `None`, having built nothing, if
    /// it cannot. The code exits unless the callee is `call_function` and
    /// its `this` value is the native function.
    fn try_native_call_through_call(
        &mut self,
        instruction: &Instruction,
        call_function: CellId,
        feedback: &CallFeedbackSnapshot,
    ) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            argument_count,
            callee,
            this_value,
            arguments,
            ..
        } = instruction
        else {
            return Ok(None);
        };
        let Some(native) = self
            .snapshot
            .optional(feedback.forwarded)
            .filter(|forwarded| forwarded.forwarding == Forwarding::Call)
            .and_then(|forwarded| forwarded.native_call)
            .filter(|native| native.entry.is_some())
        else {
            return Ok(None);
        };
        if !self.may_speculate(ExitKind::BadCallTarget) {
            return Ok(None);
        }
        let Handling::Generic(info) = handling(OpCode::Call) else {
            unreachable!("calls are generic instructions");
        };
        // NB: The node always takes the callee, the `this` value and the
        //     arguments as inputs, which its slow path stores to their frame
        //     slots for the generic call.
        let mut inputs = ZoneVec::with_capacity_in(arguments.len() + 2, self.work);
        inputs.extend([*callee, *this_value]);
        inputs.extend(arguments.iter().copied());
        let without_frames = self.inlined_frame_bytes_of_call(&inputs);
        if without_frames.is_none() && (self.function.is_virtual() || !self.call_operands_are_values(&inputs)) {
            return Ok(None);
        }
        self.check_callee(*callee, call_function)?;
        self.check_callee(*this_value, native.function)?;
        let slots_offset = u64::from(self.runtime.offsets.execution_context_slots);
        self.reserve_call_frame(slots_offset + 8 * u64::from(argument_count.saturating_sub(1)));
        self.embed(call_function);
        self.embed(native.function);
        self.embed(native.realm);
        // NB: A call of a function of another realm makes this code's realm current again when it returns.
        self.embed(self.runtime.realm);
        let op = Op::CallNative {
            executable: self.function.index,
            pc: self.function.pc,
            inlined_frame_bytes: without_frames.unwrap_or(0),
            stores_operands: false,
            through_call: true,
            target: self.native_call_target(native),
        };
        if without_frames.is_some() {
            return self
                .build_call_without_inlined_frames(instruction, op, &inputs)
                .map(Some);
        }
        self.build_generic_node_with_inputs(instruction, info, op, &inputs, None)
            .map(Some)
    }

    /// The index of `target` in the graph's `native_call_targets`, for the
    /// `CallNative` node that calls it.
    pub(super) fn native_call_target(&mut self, target: crate::snapshot::NativeCallTarget) -> u32 {
        let index = u32::try_from(self.graph.native_call_targets.len()).expect("target count fits in u32");
        self.graph.native_call_targets.push(target);
        index
    }

    /// Builds a `Call` of a function the code holds as a constant, like a
    /// method of a prototype, as a `CallDirect` node, or returns `None` if
    /// it cannot call the callee directly.
    fn try_direct_call_of_constant(&mut self, instruction: &Instruction) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call { callee, .. } = instruction else {
            return Ok(None);
        };
        let Some(slot) = self.peek(*callee) else {
            return Ok(None);
        };
        match self.graph.constant_value(slot.node) {
            Some(bits) => self.try_direct_call_of_function(instruction, bits),
            None => Ok(None),
        }
    }

    /// Builds a `Call` whose callee is the function `bits` as a `CallDirect`
    /// node, or returns `None` if it cannot call the function directly.
    fn try_direct_call_of_function(
        &mut self,
        instruction: &Instruction,
        bits: u64,
    ) -> Result<Option<Flow>, CompileFailure> {
        let Some(target) = self
            .direct_call_functions
            .get(&bits)
            .copied()
            .filter(|target| target.function.realm == self.runtime.realm)
        else {
            return Ok(None);
        };
        self.build_direct_call(instruction, target)
    }

    /// Builds a `Call` that calls `target` directly as a `CallDirect` node.
    fn build_direct_call(
        &mut self,
        instruction: &Instruction,
        target: crate::snapshot::DirectCallTarget,
    ) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            argument_count,
            callee,
            this_value,
            arguments,
            ..
        } = instruction
        else {
            unreachable!("direct calls are of Call instructions");
        };
        let Handling::Generic(info) = handling(OpCode::Call) else {
            unreachable!("calls are generic instructions");
        };
        // NB: Calls of ECMAScript functions of another realm are the runtime's (see `RuntimeOffsets::vm_current_realm`).
        if target.function.realm != self.runtime.realm {
            return Ok(None);
        }
        // A direct call copies its inputs straight into the callee's frame, except in inlined callees whose
        // frames are written whole, and for the virtual arguments object. Even calls whose target does not
        // read `this` take it for their slow paths.
        let mut inputs = ZoneVec::with_capacity_in(arguments.len() + 2, self.work);
        inputs.extend([*callee, *this_value]);
        inputs.extend(arguments.iter().copied());
        // NB: Calls without those frames check their callee, unless it is constant (see
        //     `check_call_without_frames_target()`), and are generic where those checks exited before.
        let without_frames = self.inlined_frame_bytes_of_call(&inputs);
        let function_bits = self.boxed_object(target.function.function);
        let constant_callee = !target.closures
            && self
                .peek(*callee)
                .is_some_and(|slot| self.graph.constant_value(slot.node) == Some(function_bits));
        if without_frames.is_some() && !constant_callee && !self.may_check_callee(target.closures) {
            return Ok(None);
        }
        if let Some(index) = target.environment {
            let snapshot = self.snapshot;
            let Some(template) = snapshot[self.function.executable.environment_templates].get(index as usize) else {
                return Ok(None);
            };
            for cell in &snapshot[template.cells] {
                self.embed(*cell);
            }
        }
        let index = self.add_direct_call_target(target, *argument_count);
        if let Some(inlined_frame_bytes) = without_frames {
            if !constant_callee {
                self.check_call_without_frames_target(*callee, target)?;
            }
            let op = Op::CallDirect {
                executable: self.function.index,
                pc: self.function.pc,
                inlined_frame_bytes,
                stores_operands: false,
                target: index,
                is_proxy_get: false,
            };
            return self
                .build_call_without_inlined_frames(instruction, op, &inputs)
                .map(Some);
        }
        let stores_operands = self.function.is_virtual();
        if !self.call_operands_are_values(&inputs) {
            inputs.clear();
        }
        let op = Op::CallDirect {
            executable: self.function.index,
            pc: self.function.pc,
            inlined_frame_bytes: 0,
            stores_operands: stores_operands && !inputs.is_empty(),
            target: index,
            is_proxy_get: false,
        };
        self.build_generic_node_with_inputs(instruction, info, op, &inputs, None)
            .map(Some)
    }

    /// Adds `target` to the graph's `direct_call_targets`, for a direct call with `argument_count` arguments, and
    /// returns its index there. Embeds what the call's code refers to, but for the cells of an environment template.
    fn add_direct_call_target(&mut self, target: crate::snapshot::DirectCallTarget, argument_count: u32) -> u32 {
        let slots_offset = u64::from(self.runtime.offsets.execution_context_slots);
        let slot_count = u64::from(target.registers_and_locals_and_constants_count)
            + u64::from(argument_count.max(target.function.formal_parameter_count));
        self.reserve_call_frame(slots_offset + 8 * slot_count);
        // NB: Calls of closures check the callee's shared data. The code
        //     must not keep the closure the site saw first alive, with all
        //     its environment holds.
        if target.closures {
            self.embed(target.function.shared_data);
        } else {
            self.embed(target.function.function);
            self.embed_frame_fields(target.function_fields);
        }
        self.embed(target.executable);
        self.embed(target.function.realm);
        if target.function.uses_this && !target.function.strict {
            self.embed(target.function.global_this);
        }
        let index = u32::try_from(self.graph.direct_call_targets.len()).expect("target count fits in u32");
        self.graph.direct_call_targets.push(target);
        index
    }

    /// A `CallDirect` node for the accessor function or (if `is_proxy_get`) proxy trap `target`, which checks established
    /// that the property access being built calls, with the object `this` as its `this` value. Its frame state resumes
    /// after the instruction with the result in `dst`. It runs without the frames of `inlined_frame_bytes` of the inlined
    /// calls it is in (see `accessor_inlined_frame_bytes()`).
    pub(super) fn emit_direct_accessor_call(
        &mut self,
        target: crate::snapshot::DirectCallTarget,
        this: NodeId,
        arguments: &[NodeId],
        dst: Operand,
        inlined_frame_bytes: u32,
        is_proxy_get: bool,
    ) -> NodeId {
        let function = self.boxed_object(target.function.function);
        let function = self.constant(function);
        let mut inputs = ZoneVec::with_capacity_in(2 + arguments.len(), self.work);
        inputs.extend([function, this]);
        inputs.extend_from_slice(arguments);
        let argument_count = u32::try_from(arguments.len()).expect("argument count fits in u32");
        let op = Op::CallDirect {
            executable: self.function.index,
            pc: self.function.pc,
            inlined_frame_bytes,
            stores_operands: false,
            target: self.add_direct_call_target(target, argument_count),
            is_proxy_get,
        };
        let node = self.emit(op, &inputs, Some(Repr::Tagged));
        let frame_state = self.resume_after_frame_state(dst.raw());
        self.graph.nodes[node.index()].frame_state = Some(frame_state);
        node
    }

    /// Checks that the callee of a direct call of `target` that runs without
    /// the frames of the inlined calls it is in is the target (or a closure
    /// of its function, if the site called those), exiting otherwise.
    /// Where such checks exited before, the call is generic instead.
    ///
    /// OPTIMIZATION: Calling another callee there takes the frames of the
    ///               inlined calls created by the runtime first, every time,
    ///               which costs more than a generic call. Its exit lets
    ///               the next compilation make one.
    fn check_call_without_frames_target(
        &mut self,
        callee: Operand,
        target: crate::snapshot::DirectCallTarget,
    ) -> Result<(), CompileFailure> {
        if target.closures {
            let value = self.read(callee)?;
            self.emit_checked(
                Op::CheckClosure {
                    shared_data: target.function.shared_data,
                },
                &[value],
                None,
            );
            return Ok(());
        }
        self.check_callee(callee, target.function.function)
    }

    /// For a direct or native call in an inlined callee that can run
    /// without the frames of the inlined calls it is in, with its operands
    /// `inputs` as inputs: the bytes of those frames, which the call leaves
    /// room for below its callee's frame (see `Op::CallDirect`).
    ///
    /// Those frames must all run in the compiled function's script (see
    /// `inlined_frames_run_in_compiled_function_script()`). The legacy
    /// `arguments` of those that have them come from their frame states, so
    /// their arguments must all be values.
    fn inlined_frame_bytes_of_call(&self, inputs: &[Operand]) -> Option<u32> {
        let call = self.function.inline.as_ref()?;
        if !self.call_operands_are_values(inputs) || !self.inlined_frames_run_in_compiled_function_script() {
            return None;
        }
        u32::try_from(call.frame_bytes).ok()
    }

    /// Whether the inlined callee being built and the inlined callees it is
    /// in all run in the compiled function's script, or are builtins.
    ///
    /// Stack walks that only look at the realms and scripts of frames do
    /// not see the frames of inlined calls that calls run without, so they
    /// must all run in the compiled function's script (inlined callees run
    /// in its realm).
    pub(super) fn inlined_frames_run_in_compiled_function_script(&self) -> bool {
        let Some(compiled_function_fields) = self
            .callers
            .first()
            .and_then(|caller| caller.executable.function_fields)
        else {
            return false;
        };
        let runs_like_compiled_function = |executable: &crate::snapshot::ExecutableSnapshot| {
            executable.builtin
                || executable
                    .function_fields
                    .is_some_and(|fields| fields.has_script_or_module_of(&compiled_function_fields))
        };
        core::iter::once(&self.function)
            .chain(self.callers.iter().skip(1))
            .all(|function| runs_like_compiled_function(function.executable))
    }

    /// Builds a direct or native call in an inlined callee that runs without
    /// the frames of the inlined calls it is in (see `Op::CallDirect`), with
    /// the values of `inputs` as inputs. Its value is the call's result.
    fn build_call_without_inlined_frames(
        &mut self,
        instruction: &Instruction,
        op: Op<'z>,
        inputs: &[Operand],
    ) -> Result<Flow, CompileFailure> {
        let mut input_nodes = ZoneVec::with_capacity_in(inputs.len(), self.work);
        for operand in inputs {
            let node = self.read(*operand)?;
            input_nodes.push(node);
        }
        let mut destination = None;
        instruction.for_each_operand(|operand, role| {
            if role.is_written() {
                destination.get_or_insert(operand);
            }
        });
        let destination = destination.expect("a call writes its destination");
        let node = self.emit(op, &input_nodes, Some(Repr::Tagged));
        // NB: Resuming after the call, the frame's destination holds the
        //     result already.
        let frame_state = self.resume_after_frame_state(destination.raw());
        self.graph.nodes[node.index()].frame_state = Some(frame_state);
        self.write(destination, node)?;
        Ok(Flow::Continue)
    }

    /// The slow path of a `Call` or `CallConstruct` in an inlined callee,
    /// built in the current block as a `CallNative` node that runs without
    /// the frames of the inlined calls it is in, like `try_direct_call()`
    /// builds the call: where the site saw a single native callee that a
    /// generic call calls directly (see `prepare_generic_call()`), checked
    /// like it checks it, and the call can run without those frames (see
    /// `inlined_frame_bytes_of_call()`). Returns `None`, having built
    /// nothing, otherwise. A `CallSlowPath` node would publish the frames.
    pub(super) fn try_native_call_in_slow_path(&mut self) -> Result<Option<NodeId>, CompileFailure> {
        // NB: A construct has no `this` value.
        let (dst, callee, this_value, arguments) =
            match self.function.instructions[self.function.instruction_index].instruction {
                Instruction::Call {
                    dst,
                    callee,
                    this_value,
                    arguments,
                    ..
                } => (dst, callee, Some(this_value), arguments),
                Instruction::CallConstruct {
                    dst, callee, arguments, ..
                } => (dst, callee, None, arguments),
                _ => return Ok(None),
            };
        let Some((native, call_function)) = self
            .function
            .generic_call
            .and_then(|call| self.graph.generic_calls[call as usize].native)
        else {
            return Ok(None);
        };
        let mut inputs = ZoneVec::with_capacity_in(arguments.len() + 2, self.work);
        inputs.push(callee);
        inputs.extend(this_value);
        inputs.extend(arguments.iter().copied());
        let Some(inlined_frame_bytes) = self.inlined_frame_bytes_of_call(&inputs) else {
            return Ok(None);
        };
        if !self.may_speculate(ExitKind::BadCallTarget) {
            return Ok(None);
        }
        match (call_function, this_value) {
            (Some(call_function), Some(this_value)) => {
                self.check_callee(callee, call_function)?;
                self.check_callee(this_value, native.function)?;
            }
            _ => self.check_callee(callee, native.function)?,
        }
        let mut input_nodes = ZoneVec::with_capacity_in(inputs.len(), self.work);
        for operand in &inputs {
            let node = self.read(*operand)?;
            input_nodes.push(node);
        }
        let target = self.native_call_target(native);
        let op = Op::CallNative {
            executable: self.function.index,
            pc: self.function.pc,
            inlined_frame_bytes,
            stores_operands: false,
            through_call: call_function.is_some(),
            target,
        };
        let node = self.emit(op, &input_nodes, Some(Repr::Tagged));
        // NB: Resuming after the call, the frame's destination holds the
        //     result already.
        let frame_state = self.resume_after_frame_state(dst.raw());
        self.graph.nodes[node.index()].frame_state = Some(frame_state);
        Ok(Some(node))
    }

    /// The arguments for `f.apply(receiver, args)` when they come from an inlined
    /// caller or a packed array literal immediately before the call.
    fn known_apply_arguments(&self, operand: Operand) -> Option<(ZoneVec<'a, InlineValue>, u32)> {
        if self.holds_virtual_arguments(operand) {
            return self.inlined_call_arguments();
        }
        let array = self.peek(operand)?.node;
        let Op::AllocateArray { count, shared: None } = self.graph.node(array).op else {
            return None;
        };
        // NB: Only the literal's initializers may follow the allocation. Nothing
        //     can have changed its length or elements, and a literal with holes
        //     uses the slow path instead of AllocateArray.
        let body = &self.graph.block(self.block).body;
        let start = body.len().checked_sub(count as usize + 1)?;
        if body[start] != array {
            return None;
        }
        let mut arguments = ZoneVec::with_capacity_in(count as usize, self.work);
        for (index, &store) in (0u32..).zip(&body[start + 1..]) {
            let store = self.graph.node(store);
            if !matches!(store.op, Op::InitializeElement { index: slot } if slot == index) || store.inputs[0] != array {
                return None;
            }
            arguments.push(InlineValue::Node(store.inputs[1]));
        }
        Some((arguments, count))
    }

    /// Inlines a `Call`, if its callee is a function the code knows, or its feedback saw closures of a single function that qualifies,
    /// or a single function its callee forwarded every call to: through
    /// `Function.prototype.call` (`f.call(this_arg, ...)`), through
    /// `Function.prototype.apply` with virtual arguments or a fresh array
    /// literal, through a proxy, or as a bound function.
    /// Returns `None`, having built nothing that matters, if it does not.
    pub(super) fn try_inline_call(&mut self, instruction: &Instruction) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            call_feedback,
            dst,
            callee,
            this_value,
            argument_count,
            arguments,
            ..
        } = instruction
        else {
            return Ok(None);
        };
        if let Some(flow) = self.try_inline_closure_call(instruction)? {
            return Ok(Some(flow));
        }
        let call_site = |builder: &Self, index, callback| InlinedCallSite {
            callback,
            ..InlinedCallSite::new(
                index,
                InlineValue::Operand(*this_value),
                builder.inline_operands(arguments),
                *argument_count,
                *dst,
            )
        };
        // NB: A callee the code knows exactly is what the call calls, whatever callees its feedback saw.
        if let Some(index) = self.constant_inlinable_function(*callee) {
            let callback = self
                .call_feedback(*call_feedback)
                .filter(|feedback| feedback.inline_executable == Some(index))
                .and_then(|feedback| forwarded_callback(self.snapshot, &feedback));
            let call = call_site(self, index, callback);
            if let Some(flow) = self.inline_call(call)? {
                return Ok(Some(flow));
            }
        }
        let checked_call = |builder: &mut Self, index, closures, callback| {
            let call = call_site(builder, index, callback);
            let call = builder.checked_call_target(call, *callee, closures)?;
            builder.inline_call(call)
        };
        // NB: The feedback of a builtin's calls comes from all its callers,
        //     whose callbacks it calls, so it says nothing about this one.
        //     Calls of its callback inline what its call site passed it.
        if self.function.executable.is_inlined_builtin() {
            let Some(Some(callback)) = self.callback_call_feedback(*call_feedback) else {
                return Ok(None);
            };
            let Some(index) = callback.inline_executable else {
                return Ok(None);
            };
            let closures = callback.flags & call_feedback_flags::POLYMORPHIC != 0;
            return checked_call(self, index, closures, None);
        }
        if let Some(flow) = self.try_inline_callee_cases(instruction)? {
            return Ok(Some(flow));
        }
        let Some(feedback) = self.call_feedback(*call_feedback) else {
            return Ok(None);
        };
        if let Some(index) = feedback.inline_executable {
            let closures = feedback.flags & call_feedback_flags::POLYMORPHIC != 0;
            return checked_call(self, index, closures, forwarded_callback(self.snapshot, &feedback));
        }
        if feedback.forwarded.is_empty()
            && let Some(flow) = self.try_inline_constant_callee(instruction)?
        {
            return Ok(Some(flow));
        }
        let Some(forwarded) = self.snapshot.optional(feedback.forwarded) else {
            return Ok(None);
        };
        let Some(index) = forwarded.inline_executable else {
            return Ok(None);
        };
        // NB: Calls through `call` and `apply` that went to closures of one
        //     function check the function they call is one of them, and
        //     inline it with the environments of the closure called.
        let forwarded_closures = feedback.flags & call_feedback_flags::FORWARDED_CLOSURES != 0;
        let call = match forwarded.forwarding {
            // NB: Callbacks are inlined into the builtin they were passed to.
            Forwarding::Callback => return Ok(None),
            Forwarding::Call => {
                if self.constant_intrinsic(*callee) != Some(Intrinsic::FunctionPrototypeCall) {
                    return Ok(None);
                }
                let call = InlinedCallSite::through_call(index, arguments, *argument_count, *dst, self.work);
                self.checked_call_target(call, *this_value, forwarded_closures)?
            }
            Forwarding::Apply => {
                // NB: `Reflect.apply(f, this, list)` calls what `f.apply(this, list)` calls where the list is an
                //     object, which a known list is.
                let (function, this, forwarded_arguments) = match arguments[..] {
                    [this, list] if self.constant_intrinsic(*callee) == Some(Intrinsic::FunctionPrototypeApply) => {
                        (*this_value, this, list)
                    }
                    [function, this, list] => (function, this, list),
                    _ => return Ok(None),
                };
                let this = InlineValue::Operand(this);
                let call = if let Some((arguments, count)) = self.known_apply_arguments(forwarded_arguments) {
                    InlinedCallSite::forwarded(index, this, arguments, count, *dst)
                } else if self.holds_virtual_arguments(forwarded_arguments)
                    && self.may_speculate(ExitKind::UnexpectedValue)
                {
                    InlinedCallSite {
                        argument_source: ArgumentSource::Frame,
                        ..InlinedCallSite::new(index, this, ZoneVec::new_in(self.work), forwarded.argument_count, *dst)
                    }
                } else {
                    return Ok(None);
                };
                if arguments.len() == 3 && !self.callee_is_intrinsic(*callee, &feedback, Intrinsic::ReflectApply)? {
                    return Ok(None);
                }
                self.checked_call_target(call, function, forwarded_closures)?
            }
            Forwarding::Proxy(lookup) => {
                let (Some(proxy), Some(lookup)) = (feedback.target, self.snapshot.optional(lookup)) else {
                    return Ok(None);
                };
                let forward = lookup.entry_type == PropertyCacheEntryType::GetMissingProperty;
                if !self.may_inline_calls_of(&self.snapshot.executables[index as usize])
                    || !self.may_speculate(ExitKind::BadShape)
                    || !self.may_speculate(ExitKind::UnexpectedValue)
                    || (!forward && !self.can_allocate_array(arguments.len()))
                    || !self.call_operands_are_values(arguments)
                {
                    return Ok(None);
                }
                self.embed(proxy);
                self.check_callee(*callee, proxy)?;
                let proxy = self.constant(self.boxed_object(proxy));
                let address = self.cell_address(proxy);
                let (handler, trap) = self.load_proxy_trap(address, &lookup);
                if forward {
                    call_site(self, index, None)
                } else {
                    // The apply trap receives the target, the original this value and a fresh argument array.
                    self.check_constant(trap, self.boxed_object(forwarded.target), ExitKind::BadCallTarget);
                    let target = self.emit_checked(Op::LoadProxyTarget, &[address], Some(Repr::Tagged));
                    let mut values = self.node_list();
                    for &argument in *arguments {
                        values.push(self.read(argument)?);
                    }
                    let array = self.allocate_array(&values);
                    self.release_node_list(values);
                    let arguments = [
                        InlineValue::Node(target),
                        InlineValue::Operand(*this_value),
                        InlineValue::Node(array),
                    ];
                    InlinedCallSite::forwarded(
                        index,
                        InlineValue::Node(handler),
                        ZoneVec::from_slice_in(&arguments, self.work),
                        3,
                        *dst,
                    )
                }
            }
            Forwarding::Bound => {
                let Some(bound_function) = feedback.target else {
                    return Ok(None);
                };
                let start = forwarded.bound_arguments_start as usize;
                let Some(bound_arguments) = self.snapshot[self.function.executable.feedback.bound_arguments]
                    .get(start..start + forwarded.bound_argument_count as usize)
                else {
                    return Ok(None);
                };
                for bits in core::iter::once(forwarded.bound_this).chain(bound_arguments.iter().copied()) {
                    self.embed_value(bits);
                }
                InlinedCallSite {
                    callee: Some(*callee),
                    expected_callee: Some(bound_function),
                    argument_source: ArgumentSource::Forwarded,
                    ..InlinedCallSite::new(
                        index,
                        InlineValue::Constant(forwarded.bound_this),
                        ZoneVec::from_iter_in(
                            bound_arguments
                                .iter()
                                .copied()
                                .map(InlineValue::Constant)
                                .chain(arguments.iter().copied().map(InlineValue::Operand)),
                            self.work,
                        ),
                        forwarded.bound_argument_count + argument_count,
                        *dst,
                    )
                }
            }
        };
        self.inline_call(call)
    }

    /// For the `Call` being built, with the call feedback `slot`, if it calls
    /// the callback of the inlined builtin being built (its first argument):
    /// the feedback of the builtin's call site for its callback, if it saw
    /// one, which the call is built from like a call of a site whose single
    /// callee it is.
    pub(super) fn callback_call_feedback(&self, slot: u16) -> Option<Option<CallFeedbackSnapshot>> {
        if !self.function.executable.is_inlined_builtin() {
            return None;
        }
        let instruction = self.function.instructions.get(self.function.instruction_index)?;
        let Instruction::Call {
            call_feedback, callee, ..
        } = &instruction.instruction
        else {
            return None;
        };
        if *call_feedback != slot || *callee != Operand::from_raw(self.function.layout.arguments_base()) {
            return None;
        }
        Some(self.function.inline.as_ref().and_then(|call| call.callback))
    }

    /// Whether the callee of a `Call` is the builtin `intrinsic`: the constant
    /// the code holds, or the single callee the site's feedback saw, which the
    /// code then checks the callee is.
    fn callee_is_intrinsic(
        &mut self,
        callee: Operand,
        feedback: &CallFeedbackSnapshot,
        intrinsic: Intrinsic,
    ) -> Result<bool, CompileFailure> {
        if self.constant_intrinsic(callee) == Some(intrinsic) {
            return Ok(true);
        }
        match feedback.monomorphic_intrinsic() {
            Some((target, seen)) if seen == intrinsic && self.may_speculate(ExitKind::BadCallTarget) => {
                self.check_callee(callee, target)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Check the callee against the observed target, or for multiple closures
    /// of the same function, check their shared code and use the actual closure.
    fn checked_call_target(
        &mut self,
        call: InlinedCallSite<'a>,
        function: Operand,
        closures: bool,
    ) -> Result<InlinedCallSite<'a>, CompileFailure> {
        if !closures {
            return Ok(InlinedCallSite {
                callee: Some(function),
                ..call
            });
        }
        let closure = self.read(function)?;
        Ok(InlinedCallSite {
            closure: Some(closure),
            check_closure: true,
            ..call
        })
    }

    /// Inlines a `Call` of a function the code holds as a constant, which
    /// needs no feedback: called itself (`f(...)`), through
    /// `Function.prototype.call` (`f.call(this_arg, ...)`), or through
    /// `Function.prototype.apply` with known arguments. Sites that call
    /// several functions, like a method of a constructor every class shares,
    /// call one of them where the code knows which. Returns `None`, having
    /// built nothing that matters, if it does not.
    fn try_inline_constant_callee(&mut self, instruction: &Instruction) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            dst,
            callee,
            this_value,
            argument_count,
            arguments,
            ..
        } = instruction
        else {
            return Ok(None);
        };
        let Some(index) = self.constant_inlinable_function(*this_value) else {
            return Ok(None);
        };
        if self.constant_intrinsic(*callee) == Some(Intrinsic::FunctionPrototypeApply)
            && let [this, forwarded_arguments] = *arguments
            && let Some((arguments, count)) = self.known_apply_arguments(*forwarded_arguments)
        {
            let call = InlinedCallSite::forwarded(index, InlineValue::Operand(*this), arguments, count, *dst);
            return self.inline_call(call);
        }
        if self.constant_intrinsic(*callee) != Some(Intrinsic::FunctionPrototypeCall) {
            return Ok(None);
        }
        self.inline_call(InlinedCallSite::through_call(
            index,
            arguments,
            *argument_count,
            *dst,
            self.work,
        ))
    }

    /// The builtin the function `bits` is, if the code knows it as one of its
    /// realm whose calls `build_known_builtin_call()` builds.
    fn known_builtin(&self, bits: u64) -> Option<Intrinsic> {
        self.intrinsics
            .get(&bits)
            .copied()
            .filter(|intrinsic| intrinsic.returns_this_value() || intrinsic.helper_call().is_some())
    }

    /// The builtins a call site that saw several callees saw first and last,
    /// in that order, that are builtins of the realm of the code whose calls
    /// `build_known_builtin_call()` builds.
    fn feedback_builtins(&self, call_feedback: u16) -> ZoneVec<'a, FeedbackBuiltin> {
        let mut builtins = ZoneVec::new_in(self.work);
        let Some(feedback) = self.call_feedback(call_feedback) else {
            return builtins;
        };
        if feedback.flags & call_feedback_flags::POLYMORPHIC == 0 {
            return builtins;
        }
        // NB: The snapshot knows no builtin of another realm as an intrinsic.
        let first = feedback.target.zip(feedback.target_intrinsic);
        for (target, intrinsic) in first.into_iter().chain(feedback.last_intrinsic) {
            if intrinsic.returns_this_value() || intrinsic.helper_call().is_some() {
                builtins.push(FeedbackBuiltin {
                    target,
                    bits: self.boxed_object(target),
                    intrinsic,
                });
            }
        }
        builtins
    }

    /// The functions the callee of a call may be, with the snapshot
    /// executables of those whose calls may be inlined, if the callee is a
    /// phi of a few function constants in the current block, like the
    /// methods a property lookup found for the shapes it switched on.
    fn callee_cases(&self, callee: Operand) -> Option<ZoneVec<'a, (u64, Option<u32>)>> {
        let node = self.peek(callee)?.node;
        let mut cases = ZoneVec::new_in(self.work);
        for input in self.current_phi_inputs(node)? {
            let bits = self.graph.constant_value(*input)?;
            if value::tag(bits) != value::OBJECT_TAG {
                return None;
            }
            if !cases.iter().any(|(case, _)| *case == bits) {
                cases.push((bits, self.inlinable_functions.get(&bits).copied()));
            }
        }
        if cases.len() < 2 || cases.len() > MAX_CALLEE_CASES {
            return None;
        }
        Some(cases)
    }

    /// The edges into the current block that bring the callee of a call to
    /// each of `cases`, by case, if the block is a join of nothing but them:
    /// it has no body, its only phi is the callee's, and all its
    /// predecessors jump to it. Each case can then start on its edges, which
    /// keep what the code knew there, like the shape of the receiver the
    /// `GetById` that found the methods switched on.
    fn callee_case_edges(
        &self,
        callee_phi: NodeId,
        cases: &[(u64, Option<u32>)],
    ) -> Option<ZoneVec<'a, ZoneVec<'a, BlockId>>> {
        let block = &self.graph.blocks[self.block.index()];
        if !block.body.is_empty() || block.phis != [callee_phi] {
            return None;
        }
        // NB: The phi reaches only the first case, so only the callee's slot,
        //     which each case gives its function, may hold it.
        let holders = self.frame.slots.iter().filter(|slot| slot.node == callee_phi).count();
        if holders != 1 {
            return None;
        }
        let jumps_here = |predecessor: &BlockId| matches!(self.graph.control(*predecessor).op, Op::Jump { target } if target == self.block);
        if !block.predecessors.iter().all(jumps_here) {
            return None;
        }
        let inputs = &self.graph.node(callee_phi).inputs;
        Some(ZoneVec::from_iter_in(
            cases.iter().map(|(bits, _)| {
                ZoneVec::from_iter_in(
                    block
                        .predecessors
                        .iter()
                        .zip(inputs)
                        .filter(|(_, input)| self.graph.constant_value(**input) == Some(*bits))
                        .map(|(predecessor, _)| *predecessor),
                    self.work,
                )
            }),
            self.work,
        ))
    }

    /// Makes `edges`, edges into the current block `join` (see
    /// `callee_case_edges()`), lead to a block of their own, and returns it:
    /// for the first case, `join` itself, which keeps only those edges.
    fn start_callee_case_on_edges(
        &mut self,
        join: BlockId,
        callee_phi: NodeId,
        case: usize,
        edges: &[BlockId],
    ) -> BlockId {
        if case == 0 {
            let block = &self.graph.blocks[join.index()];
            let kept_inputs = ZoneVec::from_iter_in(
                block
                    .predecessors
                    .iter()
                    .zip(&self.graph.node(callee_phi).inputs)
                    .filter(|(predecessor, _)| edges.contains(predecessor))
                    .map(|(_, input)| *input),
                self.work,
            );
            self.graph.nodes[callee_phi.index()].inputs.assign(&kept_inputs);
            self.graph.blocks[join.index()].predecessors.assign(edges);
            return join;
        }
        let block = self.graph.add_block(Block {
            predecessors: self.graph.list(edges),
            ..self.graph.new_block()
        });
        self.order.push(block);
        for predecessor in edges {
            self.graph.replace_successor(*predecessor, join, block);
        }
        block
    }

    /// Inlines a `Call` whose callee is one of a few function constants (see
    /// `callee_cases()`): an inlined call of each, or the call's slow path
    /// for those that cannot be inlined, on the edges that bring it where
    /// it can (see `callee_case_edges()`), and branching on the callee
    /// otherwise. A call site that saw several callees, the first or the
    /// last of them a builtin (see `feedback_builtins()`), branches on
    /// whether the callee is each such builtin, and takes the call's slow
    /// path for any other callee. A callee the code knows as a constant
    /// needs no branch: it builds the builtin if it is one of them, and
    /// nothing otherwise. Returns `None`, having built nothing, if it builds
    /// no such call.
    fn try_inline_callee_cases(&mut self, instruction: &Instruction) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            call_feedback,
            dst,
            callee,
            this_value,
            argument_count,
            arguments,
            ..
        } = instruction
        else {
            return Ok(None);
        };
        // NB: The cases of a phi are all the callee can be. The builtins of
        //     the feedback are only the callees the site saw first and last.
        let (cases, feedback_builtins) = match self.callee_cases(*callee) {
            Some(cases) => {
                // NB: Without a case to inline, call directly or call through
                //     a runtime helper, one generic call does better than a
                //     slow path call for each case.
                if !cases.iter().any(|(bits, index)| {
                    index.is_some_and(|index| self.may_inline_callee_case(index))
                        || self.direct_call_functions.contains_key(bits)
                        || self.known_builtin(*bits).is_some()
                }) {
                    return Ok(None);
                }
                (cases, None)
            }
            None => {
                let mut builtins = self.feedback_builtins(*call_feedback);
                let Some(callee_state) = self.peek(*callee) else {
                    return Ok(None);
                };
                // NB: A callee the code knows is what the call calls: one of
                //     the builtins, without a branch, or another function,
                //     which the paths for known callees call.
                if let Some(known) = self.graph.constant_value(callee_state.node) {
                    builtins.retain(|builtin| builtin.bits == known);
                }
                if builtins.is_empty() {
                    return Ok(None);
                }
                let cases = ZoneVec::from_iter_in(builtins.iter().map(|builtin| (builtin.bits, None)), self.work);
                (cases, Some(builtins))
            }
        };
        let exhaustive = feedback_builtins.is_none();
        let Handling::Generic(info) = handling(OpCode::Call) else {
            unreachable!("calls are generic instructions");
        };
        // NB: Every case continues with the frame the call starts with, but
        //     for the destination, which the cases' values join in. The slow
        //     path keeps the destination in an SSA value, and touches no
        //     other slot.
        let Some(dst_slot) = self.function.layout.tracked_index(*dst) else {
            return Ok(None);
        };
        let mut operands = core::iter::once(*callee)
            .chain(core::iter::once(*this_value))
            .chain(arguments.iter().copied());
        if self.graph.legacy_arguments.contains(&dst.raw())
            || info.reads_whole_frame
            || crate::codegen::slow_path_call(OpCode::Call).is_none()
            || operands.any(|operand| self.holds_virtual_arguments(operand))
        {
            return Ok(None);
        }
        let Some(SlotState {
            node: callee_phi,
            in_sync: callee_in_sync,
        }) = self.peek(*callee)
        else {
            return Ok(None);
        };
        let Some(callee_slot) = self.function.layout.tracked_index(*callee) else {
            return Ok(None);
        };
        // NB: The builder knows the builtins of the feedback from here on, as
        //     their cases call them.
        if let Some(builtins) = &feedback_builtins {
            for builtin in builtins {
                self.embed(builtin.target);
                self.intrinsics.insert(builtin.bits, builtin.intrinsic);
            }
            if let Some(known) = self.graph.constant_value(callee_phi) {
                let intrinsic = builtins
                    .iter()
                    .find(|builtin| builtin.bits == known)
                    .expect("a known callee is one of the builtins")
                    .intrinsic;
                return self.build_known_builtin_call(instruction, intrinsic);
            }
        }
        let edges = if exhaustive {
            self.callee_case_edges(callee_phi, &cases)
        } else {
            None
        };
        let callee_value = match edges {
            Some(_) => None,
            None => Some(self.read(*callee)?),
        };
        let join = self.block;
        let frame = self.frame.clone();
        let mut results = ZoneVec::new_in(self.work);
        let mut case_shapes = ZoneVec::new_in(self.work);
        // NB: An inlined case leaves only what it ran itself, and the join comes after any of the cases.
        let mut a_case_runs_other_code = self.instruction_runs_other_code;
        for (case, (bits, index)) in cases.iter().enumerate() {
            let mut next_case = None;
            match (&edges, callee_value) {
                (Some(edges), _) => {
                    self.block = self.start_callee_case_on_edges(join, callee_phi, case, &edges[case]);
                    // NB: Here the callee is the case's function, which frame
                    //     states of the case give it as.
                    let function = self.constant(*bits);
                    self.frame.slots[callee_slot] = SlotState {
                        node: function,
                        in_sync: callee_in_sync,
                    };
                    self.function.eager_frame_state = None;
                }
                // NB: The callee is one of the cases, so the last one needs
                //     no branch, unless there are other callees.
                (None, Some(callee_value)) if case + 1 < cases.len() || !exhaustive => {
                    let expected = self.constant(*bits);
                    let (if_true, if_false) =
                        self.branch_both_ways(BranchCondition::TaggedEquals { equal: true }, &[callee_value, expected]);
                    self.block = if_true;
                    next_case = Some(if_false);
                }
                _ => {}
            }
            let inlined = match index {
                Some(index) if self.may_inline_callee_case(*index) => self.inline_call(InlinedCallSite::new(
                    *index,
                    InlineValue::Operand(*this_value),
                    self.inline_operands(arguments),
                    *argument_count,
                    *dst,
                ))?,
                _ => None,
            };
            let inlined = match (inlined, self.known_builtin(*bits)) {
                (Some(flow), _) => Some(flow),
                (None, Some(intrinsic)) => self.build_known_builtin_call(instruction, intrinsic)?,
                (None, None) => None,
            };
            let inlined = match inlined {
                Some(flow) => Some(flow),
                None => self.try_direct_call_of_function(instruction, *bits)?,
            };
            let flow = match inlined {
                Some(flow) => flow,
                None => self
                    .try_build_slow_path_call(instruction, info)?
                    .expect("calls have a slow path on values"),
            };
            if matches!(flow, Flow::Continue) {
                let node = self.frame.slots[dst_slot].node;
                debug_assert!(
                    (0..frame.slots.len()).all(|slot| slot == dst_slot
                        || (slot == callee_slot && edges.is_some())
                        || frame.slots[slot] == self.frame.slots[slot]),
                    "cases change no slot but the destination"
                );
                results.push((self.block, node, *bits));
                case_shapes.push(self.frame.fresh_shapes.take());
            }
            a_case_runs_other_code |= self.instruction_runs_other_code;
            self.frame.clone_from(&frame);
            if let Some(next_case) = next_case {
                self.block = next_case;
            }
        }
        if !exhaustive {
            // NB: Any other callee takes the call's slow path.
            if let Flow::Continue = self
                .try_build_slow_path_call(instruction, info)?
                .expect("calls have a slow path on values")
            {
                let node = self.frame.slots[dst_slot].node;
                results.push((self.block, node, 0));
                case_shapes.push(self.frame.fresh_shapes.take());
            }
            self.frame.clone_from(&frame);
        }
        self.instruction_runs_other_code |= a_case_runs_other_code;
        self.function.eager_frame_state = None;
        if results.is_empty() {
            return Ok(Some(Flow::Ended));
        }
        self.join_blocks(&ZoneVec::from_iter_in(
            results.iter().map(|(block, _, _)| *block),
            self.work,
        ));
        if edges.is_some() {
            // NB: The callee's phi no longer reaches here.
            let mut functions = ZoneVec::with_capacity_in(results.len(), self.work);
            for (_, _, bits) in &results {
                let function = self.constant(*bits);
                functions.push(function);
            }
            let function = if functions.iter().all(|function| *function == functions[0]) {
                functions[0]
            } else {
                self.add_phi(&functions)
            };
            self.frame.slots[callee_slot] = SlotState {
                node: function,
                in_sync: callee_in_sync,
            };
        }
        let mut values = ZoneVec::with_capacity_in(results.len(), self.work);
        for (block, value, _) in &results {
            let value = self.tagged_at_end_of(*block, *value);
            values.push(value);
        }
        let result = if values.iter().all(|value| *value == values[0]) {
            values[0]
        } else {
            self.add_phi(&values)
        };
        self.frame
            .set_common_fresh_shapes(case_shapes.iter().map(|shapes| shapes.as_slice()));
        self.write(*dst, result)?;
        Ok(Some(Flow::Continue))
    }

    /// Whether an accessor call of snapshot executable `index` may be inlined, with a closure check if `checks_closure`.
    pub(super) fn may_inline_accessor_call(&self, index: u32, checks_closure: bool) -> bool {
        self.inlinable_callee(index, InlinedCallKind::Call, checks_closure, checks_closure, &[])
            .is_some()
    }

    /// Inlines the call of the getter whose executable is snapshot executable
    /// `index` with `this` as its `this`, into `dst`, for a `GetById` that
    /// checked that it calls that getter, or with `getter`, the function it
    /// calls, checked to be a closure of that executable. Returns `None`,
    /// having built nothing that matters, if it does not.
    pub(super) fn try_inline_getter_call(
        &mut self,
        index: u32,
        getter: Option<NodeId>,
        this: InlineValue,
        dst: Operand,
    ) -> Result<Option<Flow>, CompileFailure> {
        self.inline_call(InlinedCallSite {
            closure: getter,
            check_closure: getter.is_some(),
            ..InlinedCallSite::new(index, this, ZoneVec::new_in(self.work), 0, dst)
        })
    }

    /// Inlines the call of the setter whose executable is snapshot executable
    /// `index` with `this` as its `this` and `value` as its argument, for a
    /// `PutById` that checked that it calls that setter, or with `setter`
    /// like `try_inline_getter_call()`. Returns `None`, having built nothing
    /// that matters, if it does not.
    pub(super) fn try_inline_setter_call(
        &mut self,
        index: u32,
        setter: Option<NodeId>,
        this: InlineValue,
        value: Operand,
    ) -> Result<Option<Flow>, CompileFailure> {
        let accumulator = self.frame.slots[ACCUMULATOR_REGISTER as usize];
        let flow = self.inline_call(InlinedCallSite {
            closure: setter,
            check_closure: setter.is_some(),
            ..InlinedCallSite::new(
                index,
                this,
                ZoneVec::from_slice_in(&[InlineValue::Operand(value)], self.work),
                1,
                Operand::from_raw(ACCUMULATOR_REGISTER),
            )
        })?;
        // NB: Nothing reads a setter's result.
        self.frame.slots[ACCUMULATOR_REGISTER as usize] = accumulator;
        Ok(flow)
    }

    /// Inlines the call of the initializer of the field at `index` of the
    /// constructor being built, with `this` as its `this`, into `dst`.
    /// Returns `None`, having built nothing that matters, if it does not.
    pub(super) fn try_inline_field_initializer(
        &mut self,
        dst: Operand,
        this: Operand,
        index: u32,
    ) -> Result<Option<Flow>, CompileFailure> {
        let Some(initializers) = self.function.executable.field_initializers else {
            return Ok(None);
        };
        let inline_executable = self.snapshot[initializers.inline_executables].get(index as usize);
        let Some(inline_executable) = inline_executable.copied().flatten() else {
            return Ok(None);
        };
        // NB: Constructs check that they inline the constructor the initializers are of.
        if !self.function.is_virtual() {
            if !self.may_speculate(ExitKind::UnexpectedValue) {
                return Ok(None);
            }
            let constructor = self.frame_field(FrameField::Function)?;
            let constructor = self.emit(Op::BoxCell, &[constructor], Some(Repr::Tagged));
            let expected = self.boxed_constructor(initializers.constructor);
            self.embed(initializers.constructor);
            self.emit_checked(
                Op::CheckValue {
                    expected,
                    kind: ExitKind::UnexpectedValue,
                },
                &[constructor],
                None,
            );
        }
        let arguments = ZoneVec::new_in(self.work);
        let call = InlinedCallSite::new(inline_executable, InlineValue::Operand(this), arguments, 0, dst);
        self.inline_call(call)
    }

    /// `constructor` like `Op::BoxCell` boxes it, which is the key of cache
    /// entries for its fields.
    pub(super) fn boxed_constructor(&self, constructor: CellId) -> u64 {
        crate::codegen::cell_encoding(self.runtime).value_of(constructor, self.runtime.shifted_is_cell_pattern)
    }

    /// Inlines a `Call` of a closure the compiled function creates itself,
    /// whose executable is that of its `NewFunction` instruction. Needs no
    /// feedback and no check. Returns `None`, having built nothing that
    /// matters, if the callee is no such closure.
    fn try_inline_closure_call(&mut self, instruction: &Instruction) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::Call {
            dst,
            callee,
            this_value,
            argument_count,
            arguments,
            ..
        } = instruction
        else {
            return Ok(None);
        };
        let Some(SlotState { node: closure, .. }) = self.peek(*callee) else {
            return Ok(None);
        };
        let Op::AllocateFunction {
            executable,
            shared_function_data_index,
            ..
        } = self.graph.node(closure).op
        else {
            return Ok(None);
        };
        let Some(index) = self.snapshot[self.snapshot.executables[executable as usize].closure_templates]
            .get(shared_function_data_index as usize)
            .and_then(Option::as_ref)
            .and_then(|template| template.inline_executable)
        else {
            return Ok(None);
        };
        let call = InlinedCallSite {
            closure: Some(closure),
            ..InlinedCallSite::new(
                index,
                InlineValue::Operand(*this_value),
                self.inline_operands(arguments),
                *argument_count,
                *dst,
            )
        };
        self.inline_call(call)
    }

    /// Inlines a `CallConstruct` whose feedback saw a single constructor
    /// whose construct JIT code can inline (see `ConstructTarget`). Returns
    /// `None`, having built nothing that matters, if it does not.
    pub(super) fn try_inline_construct(&mut self, instruction: &Instruction) -> Result<Option<Flow>, CompileFailure> {
        let Instruction::CallConstruct {
            call_feedback,
            dst,
            callee,
            argument_count,
            arguments,
            ..
        } = instruction
        else {
            return Ok(None);
        };
        let Some(feedback) = self.call_feedback(*call_feedback) else {
            return Ok(None);
        };
        let Some(construct) = feedback.construct else {
            return Ok(None);
        };
        if !self.may_speculate(ExitKind::BadShape) || !self.may_speculate(ExitKind::UnexpectedValue) {
            return Ok(None);
        }
        if let Some(super_constructor) = construct.super_constructor
            && !self.may_inline_super_constructor(construct.executable, super_constructor)
        {
            return Ok(None);
        }
        let call = InlinedCallSite {
            callee: Some(*callee),
            construct: Some(construct),
            ..InlinedCallSite::new(
                construct.executable,
                InlineValue::Constant(value::UNDEFINED),
                self.inline_operands(arguments),
                *argument_count,
                *dst,
            )
        };
        self.inline_call(call)
    }

    /// Whether the super() of an inlined construct of the derived
    /// constructor `constructor` here can inline the construct of `target`
    /// (see `try_inline_super_call()`), one inlined call deeper, and so on
    /// down the chain of super constructors if `target` is derived too. Each
    /// construct is checked like `inline_call()` checks it (see
    /// `inlinable_callee()`), and no super() in the chain may have exited
    /// because `inline_call()` refused its construct after all.
    fn may_inline_super_constructor(&self, constructor: u32, mut target: SuperConstructTarget) -> bool {
        let Some(constructor_executable) = self.snapshot.executables.get(constructor as usize) else {
            return false;
        };
        if self.super_call_exited(constructor) {
            return false;
        }
        // NB: The constructors inlined above `target` by then, from the derived constructor here down.
        let mut inlined_above = ZoneVec::from_slice_in(&[constructor_executable.cell], self.work);
        loop {
            let kind = if target.derived {
                InlinedCallKind::DerivedConstruct
            } else {
                InlinedCallKind::Construct
            };
            let Some(InlinableCallee { executable, .. }) =
                self.inlinable_callee(target.executable, kind, false, true, &inlined_above)
            else {
                return false;
            };
            if !target.derived {
                return true;
            }
            if self.super_call_exited(target.executable) {
                return false;
            }
            let Some(next) = executable.super_constructor else {
                return false;
            };
            inlined_above.push(executable.cell);
            target = next;
        }
    }

    /// Whether compiled code exited at a super() of the derived constructor
    /// of snapshot executable `index` because `inline_call()` refused the
    /// construct there (see `try_inline_super_call()`).
    fn super_call_exited(&self, index: u32) -> bool {
        let Some(executable) = self.snapshot.executables.get(index as usize) else {
            return true;
        };
        let Ok(decoded) = super::decoded_function(self.snapshot, executable, &self.decoded[index as usize], self.work)
        else {
            return true;
        };
        let exit_sites = &self.snapshot[executable.exit_sites];
        decoded.instructions.iter().any(|instruction| {
            matches!(
                instruction.instruction.opcode(),
                OpCode::SuperCall | OpCode::SuperCallWithForwardedArguments
            ) && exit_sites.contains(&(instruction.pc, ExitKind::BadCallTarget))
        })
    }

    /// `GetSuperConstructor` in an inlined construct of a derived
    /// constructor: its [[Prototype]], which stays the same while its shape
    /// does.
    pub(super) fn try_build_super_constructor(&mut self, dst: Operand) -> Result<bool, CompileFailure> {
        let Some(construct) = self.function.inline.as_ref().and_then(InlineCall::derived_construct) else {
            return Ok(false);
        };
        let (function, target) = self.derived_construct_function(&construct)?;
        // 13.3.7.2 GetSuperConstructor ( ), https://tc39.es/ecma262/#sec-getsuperconstructor
        // 1. Let envRec be GetThisEnvironment().
        // 2. Assert: envRec is a Function Environment Record.
        // 3. Let activeFunction be envRec.[[FunctionObject]].
        // 4. Assert: activeFunction is an ECMAScript function object.
        // 5. Let superConstructor be ! activeFunction.[[GetPrototypeOf]]().
        let function = self.boxed_object(function);
        let function = self.constant(function);
        self.check_shapes(
            function,
            &[ShapeCheck {
                shape: target.function_shape,
                dictionary_generation: None,
            }],
        );
        // 6. Return superConstructor.
        self.embed(target.function);
        let super_constructor = self.boxed_object(target.function);
        let super_constructor = self.constant(super_constructor);
        self.write(dst, super_constructor)?;
        Ok(true)
    }

    /// The derived constructor of an inlined construct, and the
    /// constructor its super() constructs with.
    fn derived_construct_function(
        &self,
        construct: &ConstructTarget,
    ) -> Result<(CellId, SuperConstructTarget), CompileFailure> {
        let invalid = |reason| CompileFailure::InvalidBytecode {
            pc: self.function.pc,
            reason,
        };
        let function = self
            .function
            .executable
            .function
            .ok_or(invalid("inlined construct without a known function"))?;
        let target = construct
            .super_constructor
            .ok_or(invalid("derived construct without a super constructor"))?;
        Ok((function.function, target))
    }

    /// `SuperCall` in an inlined construct of a derived constructor: inlines
    /// the construct of its super constructor, with the derived constructor
    /// as the new target. Its result is `this`, which `BindThisFromSuperCall`
    /// binds (see `try_build_bind_this_from_super_call()`).
    pub(super) fn try_inline_super_call(&mut self, instruction: &Instruction) -> Result<Option<Flow>, CompileFailure> {
        let Some(construct) = self.function.inline.as_ref().and_then(InlineCall::derived_construct) else {
            return Ok(None);
        };
        let (dst, super_constructor, arguments, argument_count, argument_source) = match instruction {
            Instruction::SuperCall {
                dst,
                super_constructor,
                argument_count,
                arguments,
                ..
            } => (
                dst,
                super_constructor,
                self.inline_operands(arguments),
                *argument_count,
                ArgumentSource::Call,
            ),
            // NB: The passed arguments of the derived constructor are all known, as it keeps them like legacy
            //     `arguments` (see `inline_call()`).
            Instruction::SuperCallWithForwardedArguments {
                dst, super_constructor, ..
            } => {
                let call = self
                    .function
                    .inline
                    .as_ref()
                    .expect("derived constructs are inlined calls");
                let count = call.passed_argument_count;
                let arguments = ZoneVec::from_iter_in(
                    self.legacy_argument_values()
                        .take(count as usize)
                        .map(|(_, node)| InlineValue::Node(node)),
                    self.work,
                );
                if arguments.len() != count as usize {
                    return Err(CompileFailure::InvalidBytecode {
                        pc: self.function.pc,
                        reason: "forwarded arguments of an inlined derived construct are not known",
                    });
                }
                (dst, super_constructor, arguments, count, ArgumentSource::Forwarded)
            }
            _ => return Ok(None),
        };
        let (function, target) = self.derived_construct_function(&construct)?;
        // NB: GetSuperConstructor put the super constructor there.
        let super_constructor_value = self.read(*super_constructor)?;
        let expected = self.boxed_object(target.function);
        if self.graph.constant_value(super_constructor_value) != Some(expected) {
            self.emit_checked(
                Op::CheckValue {
                    expected,
                    kind: ExitKind::UnexpectedValue,
                },
                &[super_constructor_value],
                None,
            );
        }
        // 13.3.7.1 Runtime Semantics: Evaluation, https://tc39.es/ecma262/#sec-super-keyword-runtime-semantics-evaluation
        // 6. Let result be ? Construct(superCtor, argList, newTarget).
        // NB: OrdinaryCreateFromConstructor of the construct reads "prototype" of the new target, the derived
        //     constructor.
        // NB: A derived super constructor's super() constructs with its own parent (see
        //     `may_inline_super_constructor()`).
        let next_super_constructor = if target.derived {
            let next = self
                .snapshot
                .executables
                .get(target.executable as usize)
                .and_then(|executable| executable.super_constructor);
            if next.is_none() {
                return Err(CompileFailure::InvalidBytecode {
                    pc: self.function.pc,
                    reason: "derived super constructor without a super constructor",
                });
            }
            next
        } else {
            None
        };
        let new_target = self.function.inline.as_ref().and_then(|call| call.new_target);
        let call = InlinedCallSite {
            construct: Some(ConstructTarget {
                executable: target.executable,
                super_constructor: next_super_constructor,
                ..construct
            }),
            new_target: Some(new_target.unwrap_or(function)),
            argument_source,
            ..InlinedCallSite::new(
                target.executable,
                InlineValue::Constant(value::UNDEFINED),
                arguments,
                argument_count,
                *dst,
            )
        };
        if let Some(flow) = self.inline_call(call)? {
            return Ok(Some(flow));
        }
        // NB: `may_inline_super_constructor()` checks ahead what `inline_call()` checks, but not the values at the
        //     call site, like a virtual arguments object, nor what may be speculated here. A generic SuperCall
        //     cannot run in the inlined frame, which is not the running frame: exit, which keeps the next
        //     compilation from inlining the construct.
        let frame_state = self.eager_frame_state();
        let exit = self.set_control(
            Op::Exit {
                kind: ExitKind::BadCallTarget,
            },
            &[],
        );
        self.graph.nodes[exit.index()].frame_state = Some(frame_state);
        Ok(Some(Flow::Ended))
    }

    /// `BindThisFromSuperCall` in an inlined construct of a derived
    /// constructor, whose `this` is still empty there (see
    /// `calls_super_once_before_returning()`).
    pub(super) fn try_build_bind_this_from_super_call(&mut self, result: Operand) -> Result<bool, CompileFailure> {
        if self
            .function
            .inline
            .as_ref()
            .and_then(InlineCall::derived_construct)
            .is_none()
        {
            return Ok(false);
        }
        let this_register = Operand::from_raw(THIS_VALUE_REGISTER);
        let this_value = self.read(this_register)?;
        if self.graph.constant_value(this_value) != Some(value::EMPTY) {
            return Err(CompileFailure::InvalidBytecode {
                pc: self.function.pc,
                reason: "super() of an inlined derived construct with this bound",
            });
        }
        // 13.3.7.1 Runtime Semantics: Evaluation, https://tc39.es/ecma262/#sec-super-keyword-runtime-semantics-evaluation
        // 7. Let thisER be GetThisEnvironment().
        // 8. Assert: thisER is a Function Environment Record.
        // 9. Perform ? BindThisValue(thisER, result).
        // NB: The result of the inlined construct is its `this`, an object.
        let result = self.read(result)?;
        self.write(this_register, result)?;
        // 10. Let funcObj be thisER.[[FunctionObject]].
        // 11. Assert: funcObj is an ECMAScript function object.
        // 12. Perform ? InitializeInstanceElements(result, funcObj).
        // NB: The instructions that follow do this.
        // 13. Return result.
        Ok(true)
    }

    /// `ResolveSuperBase` in an inlined callee, whose home object is known: its prototype, which stays the same while
    /// its shape does. The interpreter's slow path reads the running function, which is the caller's here.
    pub(super) fn try_build_resolve_super_base(&mut self, dst: Operand) -> Result<bool, CompileFailure> {
        if !self.function.is_virtual() {
            return Ok(false);
        }
        let super_base = self
            .function
            .executable
            .function
            .and_then(|function| function.super_base)
            .ok_or(CompileFailure::InvalidBytecode {
                pc: self.function.pc,
                reason: "inlined ResolveSuperBase without a known home object",
            })?;
        self.embed(super_base.home);
        let home = self.boxed_object(super_base.home);
        let home = self.constant(home);
        self.check_shapes(
            home,
            &[ShapeCheck {
                shape: super_base.home_shape,
                dictionary_generation: None,
            }],
        );
        let base = match super_base.prototype {
            Some(prototype) => {
                self.embed(prototype);
                self.boxed_object(prototype)
            }
            None => value::NULL,
        };
        let base = self.constant(base);
        self.write(dst, base)?;
        Ok(true)
    }

    /// `GetNewTarget` in an inlined callee with its own new.target: undefined for a call, and for a construct the
    /// constructor, which is the new target of the constructs JIT code inlines. The interpreter's slow path reads the
    /// running frame, which is the caller's here.
    pub(super) fn try_build_new_target(&mut self, dst: Operand) -> Result<bool, CompileFailure> {
        let Some(call) = self.function.inline.as_ref() else {
            return Ok(false);
        };
        let value = if let Some(new_target) = call.new_target {
            self.embed(new_target);
            self.boxed_object(new_target)
        } else {
            value::UNDEFINED
        };
        let value = self.constant(value);
        self.write(dst, value)?;
        Ok(true)
    }

    /// `this` of an inlined construct of `function`: the object its
    /// construct creates, a plain object of the prototype in its
    /// "prototype", which must still be the one it was at compile time.
    fn construct_this(&mut self, function: CellId, construct: &ConstructTarget) -> NodeId {
        // 10.1.13 OrdinaryCreateFromConstructor ( constructor, intrinsicDefaultProto [ , internalSlotsList ] ), https://tc39.es/ecma262/#sec-ordinarycreatefromconstructor
        let constructor = self.boxed_object(function);
        let constructor = self.constant(constructor);
        let constructor = self.check_shapes(
            constructor,
            &[ShapeCheck {
                shape: construct.function_shape,
                dictionary_generation: None,
            }],
        );
        self.load_constant_named(constructor, construct.prototype_offset, construct.prototype);
        self.embed(construct.this_shape);
        self.emit(
            Op::AllocateObject {
                shape: construct.this_shape,
                property_count: 0,
                reserve: construct.reserve,
            },
            &[],
            Some(Repr::Tagged),
        )
    }

    /// The value of `value` for an inlined call.
    pub(super) fn inline_value(&mut self, value: InlineValue) -> Result<NodeId, CompileFailure> {
        match value {
            InlineValue::Operand(operand) => self.read(operand),
            InlineValue::Constant(bits) => Ok(self.constant(bits)),
            InlineValue::Node(node) => Ok(node),
        }
    }

    /// Whether calls of `callee_executable` may be inlined here at all: it runs in at most two of the frames being
    /// compiled already, the inlined frames are not as deep as they may be, and no inlined call exited here before.
    /// This lets recursive functions inline their own calls twice over, and lets functions that share one executable
    /// inline each other, like the constructors that `Class.create()` returns in Prototype-style code.
    fn may_inline_calls_of(&self, callee_executable: &crate::snapshot::ExecutableSnapshot) -> bool {
        self.may_inline_calls_of_below(callee_executable, false, &[])
    }

    /// Whether the call being built may check its callee: that it is the one
    /// its feedback saw, or with `closure`, one of the closures of a function.
    fn may_check_callee(&self, closure: bool) -> bool {
        self.may_speculate(if closure {
            ExitKind::BadClosure
        } else {
            ExitKind::BadCallTarget
        })
    }

    /// Like `may_inline_calls_of()`, or with `closure`, for a call that checks
    /// its callee is a closure of the function, once the calls of the executables
    /// `inlined_above` (their cells) are inlined here, one in the other.
    fn may_inline_calls_of_below(
        &self,
        callee_executable: &crate::snapshot::ExecutableSnapshot,
        closure: bool,
        inlined_above: &[CellId],
    ) -> bool {
        self.may_inline_unchecked_calls_of_below(callee_executable, inlined_above) && self.may_check_callee(closure)
    }

    /// Like `may_inline_calls_of_below()`, for a call that inlines its
    /// callee without checking it, since the code knows exactly what it is:
    /// such a call cannot exit for another callee, even where checks of
    /// the callee exited before.
    fn may_inline_unchecked_calls_of_below(
        &self,
        callee_executable: &crate::snapshot::ExecutableSnapshot,
        inlined_above: &[CellId],
    ) -> bool {
        const MAX_RECURSION_DEPTH: usize = 2;
        let recursion_depth = core::iter::once(&self.function)
            .chain(&self.callers)
            .map(|function| function.executable.cell)
            .chain(inlined_above.iter().copied())
            .filter(|cell| *cell == callee_executable.cell)
            .count();
        recursion_depth <= MAX_RECURSION_DEPTH
            && self.callers.len() + inlined_above.len() < self.snapshot.options.inlining.max_depth as usize
    }

    /// Whether a call with a few callees (see `try_inline_callee_cases()`)
    /// may inline its call of snapshot executable `index`: calls of it may
    /// be inlined here, and it fits in the inlining budget. Small callees
    /// are charged to the budget here too, as one call inlines up to
    /// `MAX_CALLEE_CASES` of them, which may have calls with a few callees
    /// themselves.
    pub(super) fn may_inline_callee_case(&self, index: u32) -> bool {
        let Some(callee_executable) = self.snapshot.executables.get(index as usize) else {
            return false;
        };
        if callee_executable.function.is_none() || !self.may_inline_calls_of(callee_executable) {
            return false;
        }
        // NB: Builtins are always inlined (see the snapshot's inlining rules).
        if callee_executable.builtin {
            return true;
        }
        let Ok(decoded) = super::decoded_function(
            self.snapshot,
            callee_executable,
            &self.decoded[index as usize],
            self.work,
        ) else {
            return false;
        };
        let instruction_count = crate::bytecode::inlined_instruction_count(
            decoded.instructions,
            &callee_executable.layout,
            &self.snapshot[callee_executable.feedback.arith],
        );
        self.inlined_instructions + instruction_count <= self.snapshot.options.inlining.budget_instructions as usize
    }

    /// The snapshot executable `index`, if a call of the
    /// kind `kind` (a closure call if `closure`, which checks its callee if
    /// `checks_callee`) may inline it here once the
    /// executables `inlined_above` (their cells) are inlined here, one in the
    /// other: the checks of `inline_call()` that do not depend on the values
    /// at the call site, which `may_inline_super_constructor()` makes ahead
    /// of the calls that inlined constructs inline for super().
    fn inlinable_callee(
        &self,
        index: u32,
        kind: InlinedCallKind,
        closure: bool,
        checks_callee: bool,
        inlined_above: &[CellId],
    ) -> Option<InlinableCallee<'a>> {
        let snapshot = self.snapshot;
        let callee_executable = snapshot.executables.get(index as usize)?;
        // NB: Calls of ECMAScript functions of another realm are the runtime's, which changes the current realm (see
        //     `RuntimeOffsets::vm_current_realm`).
        if callee_executable.function?.realm != self.runtime.realm {
            return None;
        }
        let may_inline = if checks_callee {
            self.may_inline_calls_of_below(callee_executable, closure, inlined_above)
        } else {
            self.may_inline_unchecked_calls_of_below(callee_executable, inlined_above)
        };
        if !may_inline {
            return None;
        }
        let decoded =
            super::decoded_function(snapshot, callee_executable, &self.decoded[index as usize], self.work).ok()?;
        let instruction_count = crate::bytecode::inlined_instruction_count(
            decoded.instructions,
            &callee_executable.layout,
            &self.snapshot[callee_executable.feedback.arith],
        );
        let limits = snapshot.options.inlining;
        // NB: Builtins are always inlined (see the snapshot's inlining rules).
        // A call of a freshly allocated closure can eliminate the allocation as well as the call.
        // Let it use the last of the budget even if the body takes us over by part of one callee.
        let fresh_closure = closure && !checks_callee;
        let budget = limits.budget_instructions as usize;
        let within_budget = callee_executable.builtin
            || crate::bytecode::inlining_size(decoded.instructions) <= limits.always_inlined_instructions as usize
            || (kind != InlinedCallKind::Call && instruction_count <= limits.max_construct_instructions as usize)
            || (instruction_count <= limits.max_instructions as usize
                && (self.inlined_instructions + instruction_count <= budget
                    || (fresh_closure && self.inlined_instructions < budget)));
        if !within_budget {
            return None;
        }
        // NB: CheckClosure checks shared data, not legacy-property eligibility.
        //     Keep non-strict closure calls conservative. Frames with a virtual
        //     arguments object keep every passed argument too, which exits
        //     create the object from.
        let virtual_arguments =
            self.virtualize_arguments.compiled_function && self.virtualize_arguments.inlined_callees;
        let uses_passed_arguments = decoded.instructions.iter().any(|instruction| {
            matches!(
                instruction.instruction.opcode(),
                OpCode::CreateArguments | OpCode::GetArgument
            )
        });
        // NB: A derived constructor that passes its arguments on to super() keeps them all, like legacy `arguments`.
        let derived_construct = kind == InlinedCallKind::DerivedConstruct;
        let forwards_arguments_to_super = derived_construct
            && decoded
                .instructions
                .iter()
                .any(|instruction| instruction.instruction.opcode() == OpCode::SuperCallWithForwardedArguments);
        let has_legacy_arguments = callee_executable.supports_legacy_arguments
            || (closure && callee_executable.is_non_strict_function())
            || (virtual_arguments && uses_passed_arguments)
            || forwards_arguments_to_super;
        let callee_function = Function::new(snapshot, index, decoded, has_legacy_arguments, self.work).ok()?;
        if !can_inline(&callee_function, virtual_arguments, derived_construct) {
            return None;
        }
        // NB: Closures of a function share its code but may have other home objects, and the base of `super` property
        //     access is guarded by a shape check.
        let resolves_super_base = callee_function
            .instructions
            .iter()
            .any(|instruction| instruction.instruction.opcode() == OpCode::ResolveSuperBase);
        if resolves_super_base && (closure || !self.may_speculate(ExitKind::BadShape)) {
            return None;
        }
        let qualifies = match kind {
            InlinedCallKind::Call => true,
            InlinedCallKind::Construct => returns_no_object(&callee_function),
            InlinedCallKind::DerivedConstruct => calls_super_once_before_returning(&callee_function, self.work),
        };
        qualifies.then_some(InlinableCallee {
            executable: callee_executable,
            function: callee_function,
            has_legacy_arguments,
        })
    }

    /// Inlines the call `call` describes, if its callee qualifies.
    fn inline_call(&mut self, call: InlinedCallSite<'a>) -> Result<Option<Flow>, CompileFailure> {
        let InlinedCallSite {
            index,
            callee,
            expected_callee,
            this,
            arguments,
            passed_argument_count,
            argument_source,
            dst,
            construct,
            new_target,
            closure,
            check_closure,
            callback,
        } = call;
        let derived_construct = construct.filter(|construct| construct.super_constructor.is_some());
        // NB: The callee's frame cannot hold the virtual arguments object:
        //     the callee's generic instructions could not read it.
        if core::iter::once(&this)
            .chain(arguments.iter())
            .any(|value| matches!(value, InlineValue::Operand(operand) if self.holds_virtual_arguments(*operand)))
        {
            return Ok(None);
        }
        let Some(InlinableCallee {
            executable: callee_executable,
            function: mut callee_function,
            has_legacy_arguments,
        }) = self.inlinable_callee(
            index,
            match (construct, derived_construct) {
                (None, _) => InlinedCallKind::Call,
                (Some(_), None) => InlinedCallKind::Construct,
                (Some(_), Some(_)) => InlinedCallKind::DerivedConstruct,
            },
            closure.is_some(),
            callee.is_some() || check_closure || construct.is_some(),
            &[],
        )
        else {
            return Ok(None);
        };
        // NB: What a real frame would read for an argument that the call did not pass depends on %Object.prototype%.
        if arguments::reads_argument_not_passed(&callee_function, passed_argument_count) {
            return Ok(None);
        }
        let function = callee_executable.function.expect("inlined callees have a function");
        let instruction_count = crate::bytecode::inlined_instruction_count(
            callee_function.instructions,
            &callee_executable.layout,
            &self.snapshot[callee_executable.feedback.arith],
        );

        // NB: Bind `this` like the interpreter's inline calls do.
        let receiver = if construct.is_some() {
            // NB: Allocated once the callee is checked, below.
            self.constant(value::EMPTY)
        } else if !function.uses_this {
            self.constant(value::EMPTY)
        } else {
            let this = self.inline_value(this)?;
            if function.strict {
                this
            } else {
                match self.graph.constant_value(this) {
                    Some(value::UNDEFINED | value::NULL) => {
                        self.embed(function.global_this);
                        let global_this = self.boxed_object(function.global_this);
                        self.constant(global_this)
                    }
                    // NB: Objects are bound as they are; primitives would be boxed.
                    Some(bits) if value::tag(bits) == value::OBJECT_TAG => this,
                    Some(_) => return Ok(None),
                    None if self.may_speculate(ExitKind::NotObject) => self.check_object(this),
                    None => return Ok(None),
                }
            }
        };

        // NB: A closure check uses the shared code. Its frames carry the actual callee,
        //     so embedding the sampled closure would only keep its environment alive.
        if !check_closure {
            self.embed(function.function);
        }
        // NB: The code uses the executable as a constant, for its caches, which collections move.
        self.embed(callee_executable.cell);
        // NB: Frames of inlined calls without a closure start with the words of the function (see
        //     `Codegen::emit_frame_header()`).
        if closure.is_none()
            && let Some(fields) = callee_executable.function_fields
        {
            self.embed_frame_fields(fields);
        }
        // NB: The inlined callee reads its environments from the closure, so it takes the checked closure: nothing may
        //     move those reads to where the check has not run (see "Refinements" in `Op`).
        let closure = match closure {
            Some(closure) if check_closure => {
                self.embed(function.shared_data);
                Some(self.emit_checked(
                    Op::CheckClosure {
                        shared_data: function.shared_data,
                    },
                    &[closure],
                    None,
                ))
            }
            closure => closure,
        };
        // NB: A callee folded to this function (a method from a prototype)
        //     needs no check.
        if let Some(callee) = callee {
            let expected_callee = expected_callee.unwrap_or(function.function);
            self.embed(expected_callee);
            self.check_callee(callee, expected_callee)?;
        }
        // NB: super() creates `this` of a derived constructor.
        let receiver = match &construct {
            Some(construct) if derived_construct.is_none() => {
                self.construct_this(new_target.unwrap_or(function.function), construct)
            }
            _ => receiver,
        };
        let mut argument_values = ZoneVec::with_capacity_in(passed_argument_count as usize, self.work);
        if matches!(argument_source, ArgumentSource::Frame) {
            let count = self.emit(Op::ArgumentCount, &[], Some(Repr::Int32));
            let count = self.tagged(count);
            self.emit_checked(
                Op::CheckValue {
                    expected: value::int32(passed_argument_count.cast_signed()),
                    kind: ExitKind::UnexpectedValue,
                },
                &[count],
                None,
            );
            let arguments_base = self.function.layout.arguments_base();
            for index in 0..passed_argument_count {
                let index = self.int32_constant(index.cast_signed());
                argument_values.push(self.emit_checked(
                    Op::LoadArgument { arguments_base },
                    &[index],
                    Some(Repr::Tagged),
                ));
            }
        } else {
            for argument in arguments {
                argument_values.push(self.inline_value(argument)?);
            }
        }
        let argument_count = &passed_argument_count;
        let dst = &dst;

        // NB: Exits in the callee resume the caller after the call.
        let mut caller_live = self.live_out(self.function.instruction_index);
        // NB: A debugger shows what the variable that the call assigns holds until then.
        if let Some(slot) = self.function.layout.tracked_index(*dst)
            && !self.snapshot.options.is_debuggable
        {
            caller_live.remove(slot);
        }
        let caller_frame_state = FrameState {
            passed_argument_count: (!matches!(argument_source, ArgumentSource::Call)).then_some(passed_argument_count),
            ..self.new_frame_state(&caller_live, ResumeMode::ResumeAfter { dst: dst.raw() })
        };
        self.release_slot_set(caller_live);
        let caller_frame_state = self.graph.add_frame_state(caller_frame_state);
        let frame_bytes = self.function.inline.as_ref().map_or(0, |call| call.frame_bytes)
            + callee_executable.frame_size(self.runtime.offsets.execution_context_slots, *argument_count);
        self.graph.materialized_frame_bytes = self.graph.materialized_frame_bytes.max(frame_bytes);

        // NB: The callee's frame starts like the interpreter's inline calls set it up.
        let layout = callee_function.layout;
        let empty = self.constant(value::EMPTY);
        let undefined = self.constant(value::UNDEFINED);
        let mut slots = ZoneVec::from_elem_in(
            SlotState {
                node: empty,
                in_sync: true,
            },
            layout.tracked_slot_count(),
            self.work,
        );
        slots[crate::bytecode::THIS_VALUE_REGISTER as usize] = SlotState {
            node: receiver,
            in_sync: true,
        };
        for argument in 0..layout.number_of_arguments {
            let slot = layout
                .tracked_index(Operand::from_raw(layout.arguments_base() + argument))
                .expect("arguments are tracked");
            let node = argument_values.get(argument as usize).copied().unwrap_or(undefined);
            slots[slot] = SlotState { node, in_sync: true };
        }
        let callee_frame = AbstractFrame {
            slots,
            fields: Default::default(),
            fresh_shapes: self.frame.fresh_shapes.clone(),
            other_code_ran: self.frame.other_code_ran || self.instruction_runs_other_code,
        };
        callee_function.inline = Some(InlineCall {
            caller_frame_state,
            caller_frame: self.frame.clone(),
            closure,
            callback,
            this: receiver,
            passed_argument_count: *argument_count,
            has_legacy_arguments,
            untracked_arguments: if has_legacy_arguments {
                ZoneVec::from_slice_in(
                    argument_values
                        .get(layout.number_of_arguments as usize..)
                        .unwrap_or_default(),
                    self.work,
                )
            } else {
                ZoneVec::new_in(self.work)
            },
            continuation: None,
            returns: ZoneVec::new_in(self.work),
            return_fresh_shapes: None,
            other_code_ran: false,
            frame_bytes,
            construct,
            new_target: construct.map(|_| new_target.unwrap_or(function.function)),
        });

        // NB: Charge the callee before its nested calls can spend the same budget.
        self.inlined_instructions += instruction_count;

        // NB: Walk the callee's bytecode, then continue in the caller.
        callee_function.start_walk();
        let caller = core::mem::replace(&mut self.function, callee_function);
        self.callers.push(caller);
        self.frame = callee_frame;
        let call_block = self.block;
        self.enter_function(call_block);
        let result = self.build_function();
        let caller = self.callers.pop().expect("the caller was suspended");
        let callee_function = core::mem::replace(&mut self.function, caller);
        result?;

        let call = callee_function.inline.expect("inlined functions have a call");
        let Some(continuation) = call.continuation else {
            // NB: The callee never returns.
            return Ok(Some(Flow::Ended));
        };
        self.order.push(continuation);
        self.block = continuation;
        self.frame = call.caller_frame;
        self.frame.other_code_ran = false;
        self.instruction_runs_other_code = call.other_code_ran;
        self.frame.fresh_shapes = call.return_fresh_shapes.unwrap_or_else(|| ZoneVec::new_in(self.work));
        let values = call.returns;
        let result = if values.iter().all(|value| *value == values[0]) {
            values[0]
        } else {
            self.add_phi(&values)
        };
        self.write(*dst, result)?;
        Ok(Some(Flow::Continue))
    }

    /// `value`, with the empty value made `undefined`, like returns do.
    pub(super) fn empty_to_undefined(&mut self, value: NodeId) -> NodeId {
        if self.graph.constant_value(value) == Some(value::EMPTY) {
            return self.constant(value::UNDEFINED);
        }
        if self.graph.is_never_empty(value) {
            return value;
        }
        self.emit(Op::EmptyToUndefined, &[value], Some(Repr::Tagged))
    }

    /// Ends the current block of an inlined callee with a return of `value`
    /// to the continuation in the caller.
    pub(super) fn build_inline_return(
        &mut self,
        value: NodeId,
        empty_is_undefined: bool,
    ) -> Result<Flow, CompileFailure> {
        let call = self.function.inline.as_ref().expect("returns from inlined callees");
        let construct_this = if call.derived_construct().is_some() {
            // NB: The callee returns undefined only, once super() bound `this` (see
            //     `calls_super_once_before_returning()`), so the result is always `this`.
            Some(self.read(Operand::from_raw(THIS_VALUE_REGISTER))?)
        } else {
            call.construct.map(|_| call.this)
        };
        let value = if let Some(this) = construct_this {
            // 10.2.2 [[Construct]] ( argumentsList, newTarget ), https://tc39.es/ecma262/#sec-ecmascript-function-objects-construct-argumentslist-newtarget
            // NB: The callee returns no objects but `this` (see
            //     `returns_no_object`), so the result is always `this`.
            this
        } else if !empty_is_undefined {
            value
        } else {
            self.empty_to_undefined(value)
        };
        let continuation = match self.function.inline.as_ref().and_then(|call| call.continuation) {
            Some(continuation) => continuation,
            None => {
                let continuation = self.graph.add_block(self.graph.new_block());
                self.function
                    .inline
                    .as_mut()
                    .expect("returns from inlined callees")
                    .continuation = Some(continuation);
                continuation
            }
        };
        let call = self.function.inline.as_mut().expect("returns from inlined callees");
        call.returns.push(value);
        call.other_code_ran |= self.frame.other_code_ran || self.instruction_runs_other_code;
        let fresh_shapes = &self.frame.fresh_shapes;
        match &mut call.return_fresh_shapes {
            Some(shapes) => shapes.retain(|shape| fresh_shapes.contains(shape)),
            None => call.return_fresh_shapes = Some(fresh_shapes.clone()),
        }
        self.set_control(Op::Jump { target: continuation }, &[]);
        self.graph.blocks[continuation.index()].predecessors.push(self.block);
        Ok(Flow::Ended)
    }
}

/// The callback a call of a builtin that takes callbacks passed it, which such builtins record as forwarded calls, as
/// the feedback of a call site whose single callee it is: the builtin's calls of its callback are built like the calls
/// of such a site. Callbacks that were closures of one function are its callees like those of a site that saw them.
fn forwarded_callback(snapshot: &Snapshot, feedback: &CallFeedbackSnapshot) -> Option<CallFeedbackSnapshot> {
    let forwarded = snapshot
        .optional(feedback.forwarded)
        .filter(|forwarded| forwarded.forwarding == Forwarding::Callback)?;
    let closures = feedback.flags & call_feedback_flags::FORWARDED_CLOSURES != 0;
    Some(CallFeedbackSnapshot {
        target: Some(forwarded.target),
        flags: if closures { call_feedback_flags::POLYMORPHIC } else { 0 },
        inline_executable: forwarded.inline_executable,
        direct_call: forwarded.direct_call,
        native_call: forwarded.native_call,
        target_intrinsic: forwarded.target_intrinsic,
        ..CallFeedbackSnapshot::default()
    })
}
