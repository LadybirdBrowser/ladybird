/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lowers register allocated IR onto a `PortableMacroAssembler`.
//!
//! Compiled code is entered as `JitResult entry(VM*, ExecutionContext* frame)`
//! and keeps the VM and the frame in callee-saved registers. Frame slots are
//! embedded in the `ExecutionContext`, so they are addressed relative to the
//! frame register.
//!
//! The JIT frame (the locals area of the machine frame) holds, from the stack
//! pointer up: outgoing stack arguments of slow path calls, the operand record
//! slow paths take by reference, the index of the exit being taken, the
//! register dump of the exit stub, and the spill slots.
//!
//! Generic nodes call the interpreter's slow paths with the interpreter's
//! calling conventions (see `slow_path`). A slow path returns a control word:
//! a continuation with the next instruction's pc means the instruction is done
//! and compiled code continues; anything else returns to the caller with
//! `JitStatus::Resume` (the interpreter continues where the slow path left the
//! running execution context) or, for negative control words,
//! `JitStatus::ExitInterpreter`.

mod allocation;
mod call;
mod call_stub;
mod entry;
pub mod lowering_info;
pub use arrays::MAX_INPUT_VALUES;
pub use call::DIRECT_CALL_TEMPS;

/// Where a node finds an input that may be an immediate.
#[derive(Debug, Clone, Copy)]
enum InputValue {
    Register(Gpr),
    Constant(u64),
}
pub use call_stub::generate_call_stub;
pub use call_stub::generate_construct_stub;
pub use entry::generate_entry_trampoline;
mod array_iterators;
mod arrays;
mod atomics;
mod barriers;
mod concatenation;
mod data_views;
mod dates;
mod direct_getter;
mod elements;
mod environments;
mod float64;
mod probes;
mod property_iterator;
pub(crate) mod sites;
mod slow_path;
mod slow_path_calls;
mod speculation;
mod strings;
mod values;

pub use slow_path::SlowPathCall;
pub use slow_path::slow_path_call;

use crate::CompileFailure;
use crate::artifact::Artifact;
use crate::artifact::ArtifactWriter;
use crate::asm::Address;
use crate::asm::Architecture;
use crate::asm::Condition;
use crate::asm::Fpr;
use crate::asm::FprSet;
use crate::asm::Gpr;
use crate::asm::GprSet;
use crate::asm::JumpPatch;
use crate::asm::Label;
use crate::asm::MachineFrame;
use crate::asm::PortableMacroAssembler;
use crate::asm::Scale;
use crate::asm::StoreAddress;
use crate::asm::disassembler;
use crate::bytecode::DecodedInstruction;
use crate::bytecode::EXCEPTION_REGISTER;
use crate::bytecode::Instruction;
use crate::bytecode::OpCode;
use crate::bytecode::OperandRole;
use crate::bytecode::SlowPathAbi;
use crate::bytecode::ValueSource;
use crate::bytecode::decode_instruction;
use crate::bytecode::slow_path_layout;
use crate::code::CALLEE_SLOT;
use crate::code::ExitKind;
use crate::code::JitStatus;
use crate::code::NO_SITE;
use crate::code::Repr;
use crate::code::SiteKind;
use crate::code::ValueLocation;
use crate::ir;
use crate::ir::BlockId;
use crate::ir::BranchCondition;
use crate::ir::FrameField;
use crate::ir::Graph;
use crate::ir::Node;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::ShapeCheck;
use crate::ir::value;
use crate::regalloc::Allocation;
use crate::regalloc::Location;
use crate::regalloc::Move;
use crate::regalloc::RegisterMask;
use crate::regalloc::RegisterSet;
use crate::relocation::CellConstant;
use crate::relocation::CellEncoding;
use crate::relocation::EmbeddedCells;
use crate::relocation::RelocationKind;
use crate::snapshot::COMPRESSED_POINTER_SHIFT;
use crate::snapshot::CellId;
use crate::snapshot::ExecutableSnapshot;
use crate::snapshot::Intrinsic;
use crate::snapshot::RuntimeInfo;
use crate::snapshot::Snapshot;
use crate::snapshot::StressOptions;
use ak::Column;
use ak::Zone;
use ak::ZoneMap;
use ak::ZoneSet;
use ak::ZoneVec;
use call::Field;
use call::NewMemory;
use sites::SiteScratch;
use sites::SiteSource;

/// The most bytes of code a stub or the entry trampoline has, and of lists its code generator makes.
const STUB_CODE_LIMIT: usize = 1 << 20;
const STUB_ZONE_LIMIT: usize = 1 << 24;

/// Bit 32 of a slow path control word marks a continuation in the same frame.
const CONTINUATION_BIT: u64 = 1 << 32;

/// The registers codegen keeps for itself; none of them is allocatable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinnedRegisters {
    pub vm: Gpr,
    pub frame: Gpr,
    /// The register allocator's scratch register: moves between stack slots
    /// go through it, and node lowerings may clobber it.
    pub scratch: Gpr,
}

/// The register allocator's view of the target, and the registers codegen
/// pins: the first three callee-saved allocatable registers.
pub fn target_registers<M: PortableMacroAssembler>() -> (RegisterSet, PinnedRegisters) {
    let mut callee_saved = M::CALLEE_SAVED_GPRS.intersection(M::ALLOCATABLE_GPRS).iter();
    let mut next = || {
        callee_saved
            .next()
            .expect("the target has three callee-saved registers")
    };
    let pinned = PinnedRegisters {
        vm: next(),
        frame: next(),
        scratch: next(),
    };
    let allocatable = M::ALLOCATABLE_GPRS
        .without(pinned.vm)
        .without(pinned.frame)
        .without(pinned.scratch);
    // NB: Lowerings compute with the first floating point registers (see
    //     `Codegen::lowering_fpr()`), which hold no values.
    let allocatable_fprs = M::ALLOCATABLE_FPRS
        .iter()
        .skip(values::LOWERING_FPRS)
        .fold(0u64, |mask, register| mask | (1 << register.0));
    let registers = RegisterSet {
        allocatable_gprs: RegisterMask(u64::from(allocatable.0)),
        allocatable_fprs: RegisterMask(allocatable_fprs),
        caller_saved_gprs: RegisterMask(u64::from(M::CALLER_SAVED_GPRS.0)),
        caller_saved_fprs: RegisterMask(u64::from(M::CALLER_SAVED_FPRS.0)),
        argument_gprs: M::ARGUMENT_GPRS,
        return_gpr: M::RETURN_GPRS[0].0,
        shift_amount_gpr: M::shift_amount_gpr().map(|register| register.0),
        scratch_gpr: pinned.scratch.0,
    };
    (registers, pinned)
}

/// Generates the stub that stores every register but the pinned scratch register into the `RegisterDump` whose address
/// that one holds, for the exits of all code. It preserves the registers that values can be in.
pub fn generate_register_dump_stub<M: PortableMacroAssembler>(
    runtime: &RuntimeInfo,
) -> Result<Column<u8>, CompileFailure> {
    call_stub::generate_stub::<M>(runtime, &Snapshot::new(), 0, |codegen| {
        codegen.emit_store_registers_in_dump();
        codegen.masm.ret();
        Ok(())
    })
}

/// The registers an exit stub saves in its `RegisterDump`: every GPR and
/// FPR encoding below these counts (16 + 16 on x86-64, 31 + 32 on AArch64).
pub fn register_dump_counts<M: PortableMacroAssembler>() -> (u32, u32) {
    let gprs = M::ALLOCATABLE_GPRS
        .union(M::CALLER_SAVED_GPRS)
        .union(M::CALLEE_SAVED_GPRS)
        .union(M::SCRATCH_GPRS)
        .with(M::FRAME_POINTER);
    let fprs = M::ALLOCATABLE_FPRS
        .union(M::CALLER_SAVED_FPRS)
        .union(M::CALLEE_SAVED_FPRS)
        .union(M::SCRATCH_FPRS);
    let count = |highest: Option<u8>| u32::from(highest.map_or(0, |register| register + 1));
    (
        count(gprs.iter().next_back().map(|register| register.0)),
        count(fprs.iter().next_back().map(|register| register.0)),
    )
}

/// A register of either class, from its number in `Location`s (see
/// `regalloc::FPR_BASE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Register {
    General(Gpr),
    Float(Fpr),
}

pub(super) fn register_of(register: u8) -> Register {
    if register >= crate::regalloc::FPR_BASE {
        Register::Float(Fpr(register - crate::regalloc::FPR_BASE))
    } else {
        Register::General(Gpr(register))
    }
}

/// A list of at most 32 values (one for each register of a class), in an array of its own: the short lists that the
/// code generator makes for a node, mostly of registers, take no memory of a zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct RegisterList<T> {
    values: [T; 32],
    len: u8,
}

impl<T: Copy + Default> RegisterList<T> {
    pub(super) fn new() -> Self {
        Self {
            values: [T::default(); 32],
            len: 0,
        }
    }

    pub(super) fn push(&mut self, value: T) {
        self.values[usize::from(self.len)] = value;
        self.len += 1;
    }
}

impl<T: Copy + Default> Default for RegisterList<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> core::ops::Deref for RegisterList<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.values[..usize::from(self.len)]
    }
}

impl<T: Copy + Default> FromIterator<T> for RegisterList<T> {
    fn from_iter<I: IntoIterator<Item = T>>(values: I) -> Self {
        let mut list = Self::new();
        for value in values {
            list.push(value);
        }
        list
    }
}

/// Machine code for one graph, before it becomes `CompiledCode`. The code is in the column it was generated into.
pub struct GeneratedCode<'a> {
    /// Where the instructions end and the constants they load begin.
    pub data_offset: u32,
    /// What the code from each offset on was generated for, in emission
    /// order. Only `dump-asm` reads it, and only a compile with `dump-asm` lists it.
    pub annotations: ZoneVec<'a, (u32, CodeAnnotation)>,
    /// The on-stack replacement entry points, as (back edge pc, code offset).
    pub osr_entries: ZoneVec<'a, (u32, u32)>,
    /// What invalidates the code: the bytes to write at each offset (see
    /// `Op::AssumeValid`).
    pub invalidation_patches: ZoneVec<'a, (u32, JumpPatch)>,
    /// Where the code holds the cells it embeds, and how (see `PortableMacroAssembler::finish()`), for
    /// `relocations()`.
    pub cell_places: ZoneVec<'a, (u32, RelocationKind)>,
    /// See `CompiledCode::site_index_frame_offset`.
    pub site_index_frame_offset: i32,
    /// See `CompiledCode::register_dump_frame_offset`.
    pub register_dump_frame_offset: i32,
    /// See `CompiledCode::debug_site_index_frame_offset`.
    pub debug_site_index_frame_offset: Option<i32>,
}

/// What a run of generated code is for, so `dump-asm` can label it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeAnnotation {
    Prologue,
    Block(BlockId),
    Node(NodeId),
    /// The register allocator's moves at the end of a block, before its
    /// control node.
    BlockEndMoves,
    /// Out-of-line code of a node, emitted after the blocks.
    Deferred(NodeId),
    /// The code that takes the exit or leave site `index` (see
    /// `Artifact::site()`) of `node`.
    Exit {
        index: u32,
        node: NodeId,
    },
    /// Shared code after the blocks.
    Tail(&'static str),
}

/// Where a slow path leaves an output value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OutputSource {
    Register(Gpr),
    /// An offset into the locals area (the operand record).
    Record(u32),
}

/// Offsets within the locals area, relative to the stack pointer.
#[derive(Debug, Clone, Copy, Default)]
struct Locals {
    record: u32,
    exit_index: u32,
    /// See `CompiledCode::debug_site_index_frame_offset`.
    debug_site_index: u32,
    /// The compiled function's frame, while inlined frames are pushed.
    root_frame: u32,
    /// The control word of a slow path that did not continue, while its
    /// frame state is written.
    leave_control: u32,
    dump: u32,
    /// Where the slow paths of `CallSlowPath` nodes save registers.
    saves: u32,
    spills: u32,
}

/// Whether code compiled for a debugger has a `SiteKind::Suspended` site at `node`.
fn has_debug_site(node: &Node<'_>) -> bool {
    node.op.properties().runs_code && node.frame_state.is_some()
}

/// The code generator of a graph, which keeps its lists in the work zone (`'a`) and writes code with an assembler
/// whose memory lives for `'c`.
struct Codegen<'a, 'c, M: PortableMacroAssembler> {
    masm: M::In<'c>,
    graph: &'a Graph<'a>,
    allocation: &'a Allocation<'a>,
    /// What the graph was built from. Executable 0 is the compiled function.
    snapshot: &'a Snapshot,
    /// Whether the code is for a debugger, and execution may pause while it is suspended.
    has_debug_sites: bool,
    /// Where the lists of the code generator are.
    work: &'a Zone,
    /// The instructions that code generation decoded again, by executable and pc, so that each is decoded one time.
    decoded_instructions: ZoneMap<'a, (u32, u32), DecodedInstruction<'a>>,
    /// The runtime info of the snapshot.
    runtime: &'a RuntimeInfo,
    /// How cells are encoded, and the cells the code embeds (see `crate::relocation`).
    cell_encoding: CellEncoding,
    embedded: &'a EmbeddedCells<'a>,
    stress: StressOptions,
    pinned: PinnedRegisters,
    frame: MachineFrame,
    locals: Locals,
    gpr_dump_count: u32,
    fpr_dump_count: u32,
    block_labels: &'a [Label],
    /// Where control that goes to each block lands (see `landing_blocks()`).
    landing_blocks: &'a [BlockId],
    /// The block whose code follows that of each block (see `code_order()`).
    next_blocks: &'a [Option<BlockId>],
    exit_stub: Label,
    resume: Label,
    /// Where the prologues resume in the interpreter.
    entry_resume: Label,
    /// Where the prologues resume in the interpreter if the frame does not fit on the native stack, before they set it
    /// up.
    entry_overflow: Label,
    exit_interpreter: Label,
    /// The nodes of the code's sites, by site index, with what they are.
    sites: ZoneVec<'a, (NodeId, SiteKind)>,
    /// Out of line stubs that store an exit index and jump to the exit stub.
    exit_site_stubs: ZoneVec<'a, (Label, NodeId, ExitKind)>,
    annotations: Option<ZoneVec<'a, (u32, CodeAnnotation)>>,
    /// The block being emitted.
    block: BlockId,
    deferred_property_tests: ZoneVec<'a, probes::DeferredPropertyTest>,
    deferred_direct_calls: ZoneVec<'a, call::DeferredDirectCall<'a>>,
    deferred_allocations: ZoneVec<'a, allocation::DeferredAllocation<'a>>,
    deferred_equality_calls: ZoneVec<'a, (NodeId, Label, ComparisonUse)>,
    /// The `LoadElementOrEmpty` nodes with their missing-element and continuation labels.
    deferred_missing_elements: ZoneVec<'a, (NodeId, Label, Label)>,
    deferred_large_conversions: ZoneVec<'a, (NodeId, Label, Label)>,
    /// `InitializeNamed` nodes whose constant the allocation of their object
    /// stored already.
    absorbed_initializations: ZoneVec<'a, NodeId>,
    /// `InitializeNamed` nodes right after the allocation of their object, which still has its properties inline.
    inline_initializations: ZoneSet<'a, NodeId>,
    /// Those of them, and the `InitializeElement` nodes, that need no write barrier.
    fresh_initializations: ZoneSet<'a, NodeId>,
    /// The slots of the compiled function's frame that hold its arguments
    /// object, which the code never created, when the node being emitted
    /// (in the compiled function or an inlined callee) leaves the code after
    /// its slow path: they get the object before the interpreter continues
    /// with the frames. Whether it is a mapped one.
    leave_arguments: ZoneVec<'a, (u32, bool)>,
    /// Out of line code for slow paths that do not continue with the next
    /// instruction, emitted with the tails.
    leave_stubs: ZoneVec<'a, LeaveStub<'a>>,
    /// The node being emitted, if its slow path writes the node's frame state when it does not continue in compiled
    /// code: before it returns to the interpreter, it writes the frame state into the compiled function's frame through
    /// `RuntimeInfo::jit_exit`, which finds the values like for an exit but knows from the `SiteKind::Leave` that the
    /// code keeps running. Compiled code only writes the slots a slow path reads before calling it, so this is where
    /// the other values reach the frame. Slow paths and calls in inlined callees run in frames the runtime published
    /// with their headers only (see `SiteKind::Publish`), which the leave fills as far as they are still on the stack.
    leave_frame: Option<NodeId>,
    /// The shared code that writes the frame state of a leave.
    leave_tail: Label,
    /// The shared parts of slow path calls (see `SlowPathThunk`).
    slow_path_thunks: ZoneVec<'a, SlowPathThunk>,
    /// The code that pushes frames of inlined calls (see `emit_push_inline_frame()`).
    inline_frame_stubs: ZoneVec<'a, (call::InlineFrame<'a>, Label)>,
    /// Shared frame initialization for slow paths, after saving their registers.
    frame_initialization_stub: Option<Label>,
    /// While a `CallSlowPath` node that is a call is emitted: where the
    /// operands of its slow path are.
    slow_path_values: Option<SlowPathValues>,
    /// While `slow_path_values` is set: the index of the first of the node's inputs with each operand.
    input_of_operand: ZoneMap<'a, u32, usize>,
    /// While `slow_path_values` is set: the outputs that are SSA values, which no frame slot receives.
    slow_path_ssa_outputs: ZoneVec<'a, u32>,
    /// Lists that the lowering of a node fills, which keep their memory for the next node: the operands of a slow
    /// path call and the outputs it stores, the operands of a call, the constant fields an allocation stores, and
    /// the values of a frame.
    spare_operands: ZoneVec<'a, u32>,
    spare_outputs: ZoneVec<'a, (OutputSource, u32)>,
    spare_call_operands: ZoneVec<'a, call::CallOperand>,
    spare_fields: ZoneVec<'a, call::ConstantField>,
    spare_frame_values: ZoneVec<'a, (u32, ValueLocation)>,
    spare_bytes: ZoneVec<'a, u8>,
    /// The target of the branch on the result of the cache probe being
    /// emitted, which the probe branches to itself where it finds nothing
    /// (see `fused_probe_branch()`).
    fused_probe_failure: Option<Label>,
    /// The targets of the branch on the result of the comparison being
    /// emitted, if the comparison goes to them itself (see
    /// `fused_comparison_branch()`).
    fused_comparison: Option<(BlockId, BlockId)>,
    /// The no-ops of `AssumeValid` nodes, with the exits that the jumps
    /// replacing them go to once the code is invalidated.
    invalidation_points: ZoneVec<'a, (usize, Label)>,
    /// Whether to check that the lowerings match what they declare (see `verify_lowerings()`).
    verify: bool,
    /// The node whose code (inline or out of line) is being emitted, if any.
    emitting: Option<NodeId>,
    /// How many temps each node's lowering took (see `temp()`).
    requested_temps: &'a [core::cell::Cell<u8>],
    /// The nodes whose code used the saves area without declaring it.
    undeclared_saves_area_uses: core::cell::RefCell<ZoneVec<'a, NodeId>>,
}

/// The operands of the slow path of a `CallSlowPath` node that is a call,
/// which reads them from the node's inputs instead of frame slots (see
/// `Codegen::input_of_operand` and `Codegen::slow_path_ssa_outputs`).
#[derive(Clone, Copy)]
struct SlowPathValues {
    node: NodeId,
    /// Where the inputs in registers are.
    registers: InputRegisters,
}

/// Where the code of a slow path call or a call finds those of its inputs
/// that are in registers, once it clobbered registers.
#[derive(Debug, Clone, Copy)]
pub(super) enum InputRegisters {
    /// In their registers, except for these, which are in the saves area,
    /// in the order of their words there.
    Saved(RegisterList<Gpr>),
    /// In the register dump that publishing the frames of the inlined calls
    /// wrote (see `emit_publish_frames()`), since that clobbered every
    /// register a call clobbers.
    Dumped,
}

/// What the calls of the slow path at `address` have in common, for instructions of one executable: makes the pc in the
/// second argument register the frame's program counter, passes the VM and, if the slow path takes it, the address of the
/// instruction, and goes on to the slow path, which returns to the call.
#[derive(Clone, Copy)]
struct SlowPathThunk {
    label: Label,
    address: u64,
    /// The address of the executable's bytecode, for slow paths that take the address of the instruction.
    bytecode_address: Option<u64>,
}

/// The out of line part of a slow path call: what runs when the slow path
/// does not continue with the next instruction.
#[derive(Clone, Copy)]
struct LeaveStub<'a> {
    label: Label,
    /// See `Codegen::leave_frame`.
    leave_frame: Option<NodeId>,
    /// Outputs that are also inputs, stored back if the frame still runs.
    input_outputs: &'a [(OutputSource, u32)],
    /// See `Codegen::leave_arguments`.
    leave_arguments: &'a [(u32, bool)],
}

/// Generates code for `graph` with the register allocation `allocation`, whose registers came from
/// `target_registers::<M>()`, into `code` in place of what it holds, and writes the sites of the code into
/// `artifact`, which holds nothing. With `verify` (and in debug builds), checks that every lowering matches its
/// `lowering_info()`.
#[allow(clippy::too_many_arguments)]
pub fn generate<'a, M: PortableMacroAssembler>(
    graph: &'a Graph<'a>,
    snapshot: &'a Snapshot,
    verify: bool,
    artifact: &mut ArtifactWriter<'_>,
    allocation: &'a Allocation<'a>,
    code: &mut Column<u8>,
    embedded: &'a EmbeddedCells<'a>,
    work: &'a Zone,
) -> Result<GeneratedCode<'a>, CompileFailure> {
    let (_, pinned) = target_registers::<M>();
    let (gpr_dump_count, fpr_dump_count) = register_dump_counts::<M>();
    let mut masm = M::new(code, work);
    let cell_encoding = embedded.encoding();
    masm.forbid_untyped_cells(embedded);
    let block_labels = work.alloc_slice_from_iter(graph.blocks.iter().map(|_| masm.new_label()));
    let landing_blocks = landing_blocks(graph, allocation, work);
    let code_order = code_order(graph, landing_blocks, work);
    let next_blocks = work.alloc_slice_from_iter(graph.blocks.iter().map(|_| None));
    for pair in code_order.windows(2) {
        next_blocks[pair[0].index()] = Some(pair[1]);
    }
    let exit_stub = masm.new_label();
    let resume = masm.new_label();
    let entry_resume = masm.new_label();
    let entry_overflow = masm.new_label();
    let exit_interpreter = masm.new_label();
    let leave_tail = masm.new_label();

    let mut codegen = Codegen::<M> {
        masm,
        graph,
        allocation,
        snapshot,
        has_debug_sites: snapshot.options.is_debuggable && graph.nodes.iter().any(has_debug_site),
        work,
        decoded_instructions: ZoneMap::new_in(work),
        runtime: &snapshot.runtime,
        cell_encoding,
        embedded,
        stress: snapshot.options.stress,
        pinned,
        frame: M::frame(GprSet::EMPTY, FprSet::EMPTY, 0),
        locals: Locals::default(),
        gpr_dump_count,
        fpr_dump_count,
        block_labels,
        landing_blocks,
        next_blocks,
        exit_stub,
        resume,
        entry_resume,
        entry_overflow,
        exit_interpreter,
        sites: ZoneVec::new_in(work),
        exit_site_stubs: ZoneVec::new_in(work),
        annotations: snapshot.options.dump_asm.then(|| ZoneVec::new_in(work)),
        block: BlockId(0),
        deferred_property_tests: ZoneVec::new_in(work),
        deferred_direct_calls: ZoneVec::new_in(work),
        deferred_allocations: ZoneVec::new_in(work),
        deferred_equality_calls: ZoneVec::new_in(work),
        deferred_missing_elements: ZoneVec::new_in(work),
        deferred_large_conversions: ZoneVec::new_in(work),
        absorbed_initializations: ZoneVec::new_in(work),
        inline_initializations: ZoneSet::new_in(work),
        fresh_initializations: ZoneSet::new_in(work),
        leave_arguments: ZoneVec::new_in(work),
        leave_stubs: ZoneVec::new_in(work),
        leave_frame: None,
        leave_tail,
        slow_path_thunks: ZoneVec::new_in(work),
        inline_frame_stubs: ZoneVec::new_in(work),
        frame_initialization_stub: None,
        slow_path_values: None,
        input_of_operand: ZoneMap::new_in(work),
        slow_path_ssa_outputs: ZoneVec::new_in(work),
        spare_operands: ZoneVec::new_in(work),
        spare_outputs: ZoneVec::new_in(work),
        spare_call_operands: ZoneVec::new_in(work),
        spare_fields: ZoneVec::new_in(work),
        spare_frame_values: ZoneVec::new_in(work),
        spare_bytes: ZoneVec::new_in(work),
        invalidation_points: ZoneVec::new_in(work),
        fused_probe_failure: None,
        fused_comparison: None,
        verify: verify || cfg!(debug_assertions),
        emitting: None,
        requested_temps: work.alloc_slice_from_iter(graph.nodes.iter().map(|_| core::cell::Cell::new(0))),
        undeclared_saves_area_uses: core::cell::RefCell::new(ZoneVec::new_in(work)),
    };
    codegen.lay_out_frame()?;
    codegen.emit_prologue();
    for block in &code_order {
        codegen.emit_block(*block)?;
    }
    codegen.emit_deferred_code()?;
    codegen.emit_inline_frame_stubs()?;
    codegen.emit_slow_path_thunks();
    codegen.emit_tails();
    codegen.emit_frame_initialization_stub()?;
    let osr_entries = codegen.emit_osr_entries();
    if codegen.verify
        && let Err(errors) = codegen.verify_lowerings()
    {
        panic!("lowerings that do not match their declarations:\n{errors}");
    }

    let mut sites = SiteScratch::new_in(graph, work)?;
    for (node, kind) in &*codegen.sites {
        codegen.with_site_source(*node, *kind, |site| site.write(&mut sites, artifact))?;
    }
    let annotations = codegen.annotations.take().unwrap_or(ZoneVec::new_in(work));
    let mut invalidation_patches = ZoneVec::with_capacity_in(codegen.invalidation_points.len(), work);
    for (offset, exit) in &*codegen.invalidation_points {
        let target = codegen.masm.label_offset(*exit).expect("exit stubs are bound");
        invalidation_patches.push((
            u32::try_from(*offset).expect("code fits in 4 GiB"),
            M::jump_patch(*offset, target),
        ));
    }
    let site_index_frame_offset = codegen.local_frame_pointer_offset(codegen.locals.exit_index);
    let register_dump_frame_offset = codegen.local_frame_pointer_offset(codegen.locals.dump);
    let debug_site_index_frame_offset = codegen
        .has_debug_sites
        .then(|| codegen.local_frame_pointer_offset(codegen.locals.debug_site_index));
    let mut cell_places = ZoneVec::new_in(work);
    let data_offset = codegen.masm.finish(&mut cell_places).map_err(assembly_failure)?;
    let data_offset = u32::try_from(data_offset).expect("code fits in 4 GiB");
    Ok(GeneratedCode {
        data_offset,
        annotations,
        osr_entries,
        invalidation_patches,
        cell_places,
        site_index_frame_offset,
        register_dump_frame_offset,
        debug_site_index_frame_offset,
    })
}

/// How cells of `runtime` are encoded (see `crate::relocation`).
pub fn cell_encoding(runtime: &RuntimeInfo) -> CellEncoding {
    CellEncoding {
        heap_region_base: runtime.heap_region_base,
        value_offset_mask: runtime.heap_region_offset_mask,
        value_is_cell_pattern: runtime.shifted_is_cell_pattern,
    }
}

/// Why a compile fails when the assembler could not finish the code.
pub(crate) fn assembly_failure(error: crate::asm::AsmError) -> CompileFailure {
    // NB: The function would silently stay without compiled code.
    debug_assert!(
        !matches!(error, crate::asm::AsmError::StaleNewCell),
        "code stores into a new cell after a call, which takes a write barrier"
    );
    match error {
        crate::asm::AsmError::TooLarge => CompileFailure::TooLarge,
        crate::asm::AsmError::UnboundLabel
        | crate::asm::AsmError::BranchOutOfRange
        | crate::asm::AsmError::UntypedCell
        | crate::asm::AsmError::StaleNewCell
        | crate::asm::AsmError::UnknownCell => CompileFailure::CodeGeneration,
    }
}

/// The machine code `code` as disassembly, under headers naming the block, IR node
/// or tail each run of instructions was generated for. Calls of runtime
/// helpers and well-known values are named.
pub fn dump_code<'a>(
    graph: &'a Graph<'a>,
    executable: &'a ExecutableSnapshot,
    runtime: &'a RuntimeInfo,
    architecture: Architecture,
    code: &'a [u8],
    generated: &'a GeneratedCode<'a>,
    artifact: Artifact<'a>,
) -> CodeDump<'a> {
    CodeDump {
        graph,
        executable,
        runtime,
        architecture,
        code,
        generated,
        artifact,
    }
}

/// The text of `dump_code()`.
pub struct CodeDump<'a> {
    graph: &'a Graph<'a>,
    executable: &'a ExecutableSnapshot,
    runtime: &'a RuntimeInfo,
    architecture: Architecture,
    code: &'a [u8],
    generated: &'a GeneratedCode<'a>,
    artifact: Artifact<'a>,
}

/// What a constant in code is, if the dump of the code names it.
enum ConstantName {
    Function(&'static str),
    /// An address in the bytecode of the executable, at this offset.
    Bytecode(u64),
    Value(value::Description),
}

impl core::fmt::Display for ConstantName {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Function(symbol) => f.write_str(symbol),
            Self::Bytecode(offset) => write!(f, "bytecode @{offset}"),
            Self::Value(description) => write!(f, "{description}"),
        }
    }
}

impl CodeDump<'_> {
    fn name_constant(&self, bits: u64) -> Option<ConstantName> {
        let (runtime, executable) = (self.runtime, self.executable);
        if bits != 0 {
            let helpers = [
                (runtime.jit_call, "libjs_jit_call"),
                (runtime.jit_exit, "libjs_jit_exit"),
                (runtime.finish_direct_call, "libjs_jit_finish_direct_call"),
                (runtime.finish_async_call, "libjs_jit_finish_async_call"),
                (runtime.strictly_equals, "asm_helper_strictly_equals"),
                (runtime.heap_region_base, "js_heap_region_base"),
                (
                    runtime.heap_region_base | runtime.heap_region_offset_mask,
                    "js_heap_region_base | offset mask",
                ),
            ];
            if let Some((_, symbol)) = helpers.iter().find(|(address, _)| *address == bits) {
                return Some(ConstantName::Function(symbol));
            }
            let slow_path = runtime
                .slow_paths
                .iter()
                .flatten()
                .find(|slow_path| slow_path.address == bits);
            if let Some(slow_path) = slow_path {
                return Some(ConstantName::Function(slow_path.symbol));
            }
        }
        let bytecode_end = executable.bytecode_address + executable.bytecode.len() as u64;
        if (executable.bytecode_address..bytecode_end).contains(&bits) {
            return Some(ConstantName::Bytecode(bits - executable.bytecode_address));
        }
        let description = value::describe(bits);
        description.is_known_value().then_some(ConstantName::Value(description))
    }

    fn write_annotation(&self, f: &mut core::fmt::Formatter<'_>, annotation: &CodeAnnotation) -> core::fmt::Result {
        let (graph, layout) = (self.graph, &self.executable.layout);
        match annotation {
            CodeAnnotation::Prologue => f.write_str("prologue:\n"),
            CodeAnnotation::Block(block) => writeln!(f, "b{}:", block.0),
            CodeAnnotation::Node(node) => writeln!(f, "  {}", ir::node_text(graph, layout, *node)),
            CodeAnnotation::BlockEndMoves => f.write_str("  block end moves\n"),
            CodeAnnotation::Deferred(node) => writeln!(f, "deferred code of {}", ir::node_text(graph, layout, *node)),
            CodeAnnotation::Tail(name) => writeln!(f, "{name}:"),
            CodeAnnotation::Exit { index, node } => match self.artifact.site(*index).kind() {
                SiteKind::Exit(kind) => writeln!(f, "  exit #{index} ({kind:?}) of v{}:", node.0),
                kind => writeln!(f, "  exit #{index} ({kind:?}) of v{}:", node.0),
            },
        }
    }
}

impl core::fmt::Display for CodeDump<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let generated = self.generated;
        let mut annotations = generated.annotations.iter().peekable();
        let mut instruction_count = 0;
        let mut result = Ok(());
        disassembler::for_each_instruction(
            self.architecture,
            self.code,
            generated.data_offset as usize,
            |instruction| {
                instruction_count += 1;
                if result.is_err() {
                    return;
                }
                result = (|| {
                    while let Some((_, annotation)) =
                        annotations.next_if(|(offset, _)| *offset as usize <= instruction.offset)
                    {
                        self.write_annotation(f, annotation)?;
                    }
                    write!(f, "    {:06x}  {}", instruction.offset, instruction.text)?;
                    if let Some(name) = instruction.constant.and_then(|bits| self.name_constant(bits)) {
                        write!(f, "  ; {name}")?;
                    }
                    f.write_str("\n")
                })();
            },
        );
        result?;
        let artifact = self.artifact;
        let count = |kind: fn(SiteKind) -> bool| artifact.sites().filter(|site| kind(site.kind())).count();
        write!(
            f,
            "{} instructions, {} bytes, {} exits, {} leaves, {} publish sites, {} call sites",
            instruction_count,
            self.code.len(),
            count(|kind| matches!(kind, SiteKind::Exit(_))),
            count(|kind| kind == SiteKind::Leave),
            count(|kind| kind == SiteKind::Publish),
            count(|kind| kind == SiteKind::Call),
        )?;
        if self.generated.debug_site_index_frame_offset.is_some() {
            write!(f, ", {} suspended sites", count(|kind| kind == SiteKind::Suspended))?;
        }
        writeln!(f)
    }
}

/// For a block that ends in a cache probe and a branch on its result, where
/// the result is not live into the branch's target for failure: the branch,
/// that target and the target for success. The probe branches to the target
/// for failure itself, without producing a value, and the branch only
/// continues at the target for success. The result of a store, which is
/// whether it stored, is not live into that target either.
fn fused_probe_branch(graph: &Graph, allocation: &Allocation, block: BlockId) -> Option<(NodeId, BlockId, BlockId)> {
    let data = graph.block(block);
    let probe = *data.body.last()?;
    let control = data.control?;
    let inputs = &graph.node(control).inputs;
    if inputs.first() != Some(&probe) {
        return None;
    }
    let (failure, success) = match (&graph.node(probe).op, &graph.node(control).op) {
        (
            Op::ProbePropertyCache { .. }
            | Op::ProbeDirectIndexedGetter { .. }
            | Op::ProbeKeyedCache { .. }
            | Op::ProbeGlobalCache { .. }
            | Op::ProbeHasProperty { .. },
            Op::Branch {
                condition: BranchCondition::TaggedEquals { equal: true },
                if_true,
                if_false,
            },
        ) if graph.constant_value(inputs[1]) == Some(value::EMPTY) => (*if_true, *if_false),
        (
            Op::ProbeKeyedStore { .. }
            | Op::ProbeFieldDefinition { .. }
            | Op::ProbePropertyStore { .. }
            | Op::ProbeGlobalStore { .. },
            Op::Branch {
                condition: BranchCondition::Bool,
                if_true,
                if_false,
            },
        ) if !allocation.is_live_in(*if_true, probe) => (*if_false, *if_true),
        _ => return None,
    };
    (!allocation.is_live_in(failure, probe)).then_some((control, failure, success))
}

/// Where the code of `probe` in `block` may go where it knows that the result
/// is `answer`, true or false, if `fused_probe_branch()` is about that probe:
/// the target for that of the branch on whether the result is true that is
/// all there is at the target for success, if the result is not live into it.
fn target_of_probe_answer(
    graph: &Graph,
    allocation: &Allocation,
    landing_blocks: &[BlockId],
    block: BlockId,
    probe: NodeId,
    answer: bool,
) -> Option<BlockId> {
    let (control, _, success) = fused_probe_branch(graph, allocation, block)?;
    if graph.node(control).inputs[0] != probe {
        return None;
    }
    let success = landing_blocks[success.index()];
    let data = graph.block(success);
    if !data.phis.is_empty() || !data.body.is_empty() || !allocation.block_end_moves(success).is_empty() {
        return None;
    }
    let branch = graph.node(data.control?);
    let Op::Branch {
        condition: BranchCondition::TaggedEquals { equal },
        if_true,
        if_false,
    } = branch.op
    else {
        return None;
    };
    if branch.inputs[0] != probe || graph.constant_value(branch.inputs[1]) != Some(value::TRUE) {
        return None;
    }
    let target = if answer == equal { if_true } else { if_false };
    (!allocation.is_live_in(target, probe)).then_some(target)
}

/// What the code of a comparison does with its result.
#[derive(Clone, Copy)]
enum ComparisonUse {
    /// Puts it into its output as a `Repr::Bool`, and goes on at `done`.
    Value { done: Label },
    /// Goes to one of these blocks, like the branch it fused with.
    Branch { if_true: BlockId, if_false: BlockId },
}

/// For a block that ends in a comparison that goes through several steps and
/// a branch on its result, which nothing else uses: the targets of the
/// branch where the result is true and where it is false. The comparison goes
/// to them itself, without producing a value.
fn fused_comparison_branch(graph: &Graph, allocation: &Allocation, block: BlockId) -> Option<(BlockId, BlockId)> {
    let data = graph.block(block);
    let comparison = *data.body.last()?;
    let control = data.control?;
    let Op::Branch {
        condition: BranchCondition::Bool,
        if_true,
        if_false,
    } = graph.node(control).op
    else {
        return None;
    };
    let is_comparison = matches!(
        graph.node(comparison).op,
        Op::StringsEqual { .. }
            | Op::StringEqualsValue { .. }
            | Op::SameValue
            | Op::HasInPrototypeChain
            | Op::TypeofIs { .. }
    );
    (is_comparison
        && graph.node(control).inputs[0] == comparison
        && ![if_true, if_false]
            .iter()
            .any(|target| allocation.is_live_in(*target, comparison)))
    .then_some((if_true, if_false))
}

/// Where control that goes to each block lands: blocks that only jump on, like the edges the builder splits off
/// branches, pass it on, so jumps go straight to where they lead and those blocks have no code. The first block, which
/// the prologue falls into, and blocks that jump on in a cycle land in themselves.
fn landing_blocks<'a>(graph: &Graph, allocation: &Allocation, work: &'a Zone) -> &'a [BlockId] {
    let block_count = graph.blocks.len();
    let jumps_on = |index: usize| -> Option<BlockId> {
        let block = &graph.blocks[index];
        if index == 0
            || !block.phis.is_empty()
            || !block.body.is_empty()
            || !allocation.block_end_moves(BlockId::from_index(index)).is_empty()
        {
            return None;
        }
        match graph.node(block.control?).op {
            Op::Jump { target } => Some(target),
            _ => None,
        }
    };
    work.alloc_slice_from_iter((0..block_count).map(|index| {
        let mut landing = index;
        for _ in 0..block_count {
            match jumps_on(landing) {
                Some(target) => landing = target.index(),
                None => return BlockId::from_index(landing),
            }
        }
        BlockId::from_index(index)
    }))
}

/// The order of the code of the blocks: their own, without the ones that only jump on (nothing jumps to them, nor falls
/// into them).
///
/// OPTIMIZATION: The code of a block that jumps back to the header of a loop comes right before the code of that header,
///     where it falls into it. This saves a jump in each iteration, for one over that block where the loop is entered.
///     Only the first such block of a header moves, no cold one does, and none does where that would add a jump to it.
fn code_order<'a>(graph: &Graph, landing_blocks: &[BlockId], work: &'a Zone) -> ZoneVec<'a, BlockId> {
    let block_count = graph.blocks.len();
    let has_code = |block: &BlockId| landing_blocks[block.index()] == *block;
    let blocks = ZoneVec::from_iter_in((0..block_count).map(BlockId::from_index).filter(has_code), work);
    let lands_in = |target: &BlockId, block: BlockId| landing_blocks[target.index()] == block;
    // The block that moves before each header, and whether a block moves.
    let mut latches = ZoneVec::from_elem_in(None, block_count, work);
    let mut moves = ZoneVec::from_elem_in(false, block_count, work);
    for (position, &latch) in blocks.iter().enumerate().skip(1) {
        let Op::Jump { target } = graph.control(latch).op else {
            continue;
        };
        let header = landing_blocks[target.index()];
        // NB: The prologue falls into the first block.
        if header >= latch || header.index() == 0 || graph.block(latch).is_cold || latches[header.index()].is_some() {
            continue;
        }
        // Where the block before the latch goes on to it, it must branch to the latch or to the block after it, so that
        // it falls into the one that it does not branch to.
        let previous = graph.successors(blocks[position - 1]);
        if previous.iter().any(|successor| lands_in(successor, latch)) {
            let falls_into_next = blocks
                .get(position + 1)
                .is_some_and(|next| previous.iter().any(|successor| lands_in(successor, *next)));
            if previous.len() != 2 || !falls_into_next {
                continue;
            }
        }
        latches[header.index()] = Some(latch);
        moves[latch.index()] = true;
    }
    let mut order = ZoneVec::with_capacity_in(blocks.len(), work);
    for &block in &blocks {
        if moves[block.index()] {
            continue;
        }
        // A block that moves may be the header of another loop, whose latch comes before it.
        let start = order.len();
        let mut next = Some(block);
        while let Some(block) = next {
            order.push(block);
            next = latches[block.index()];
        }
        order[start..].reverse();
    }
    debug_assert_eq!(order.len(), blocks.len());
    order
}

fn checked_i32(value: u64) -> Result<i32, CompileFailure> {
    i32::try_from(value).map_err(|_| CompileFailure::CodeGeneration)
}

impl<'a, M: PortableMacroAssembler> Codegen<'a, '_, M> {
    // Frame layout.

    /// Sizes the locals area and decides which callee-saved registers to save.
    fn lay_out_frame(&mut self) -> Result<(), CompileFailure> {
        let argument_registers = M::ARGUMENT_GPRS.len() as u32;
        let mut outgoing_bytes = 0;
        let mut record_bytes = 0;
        // NB: Slow paths that do not continue write their frame state like
        //     exits do (see `Codegen::leave_frame`).
        let has_exits = self
            .graph
            .nodes
            .iter()
            .any(|node| node.op.exit_kind().is_some() || node.frame_state.is_some());
        let needs_saves_area = (0..self.graph.blocks.len())
            .flat_map(|block| self.graph.block_nodes(BlockId::from_index(block)))
            .any(|node| self.uses_saves_area(node));
        // NB: This sizes the record for the nodes that are no longer in any block too.
        for node in &self.graph.nodes {
            match lowering_info::lowering_info(node).record {
                lowering_info::Record::None => {}
                lowering_info::Record::Bytes(bytes) => record_bytes = record_bytes.max(bytes),
                // NB: The inputs before the arguments are the callee and the `this` value.
                lowering_info::Record::CallArguments => {
                    outgoing_bytes = outgoing_bytes.max(8 * (node.inputs.len() as u32).saturating_sub(2));
                }
                lowering_info::Record::SlowPathOperands => {
                    let (Op::Generic {
                        opcode, executable, pc, ..
                    }
                    | Op::CallSlowPath {
                        opcode, executable, pc, ..
                    }) = node.op
                    else {
                        unreachable!("only slow path calls take their operands in the record");
                    };
                    let layout = slow_path_layout(opcode);
                    let (inputs, fixed_registers) = match layout.abi {
                        SlowPathAbi::Scalar => (
                            layout
                                .fields
                                .iter()
                                .filter(|field| field.role == OperandRole::In)
                                .count(),
                            3,
                        ),
                        SlowPathAbi::ScalarInputs => (
                            layout
                                .fields
                                .iter()
                                .filter(|field| field.role != OperandRole::Out)
                                .count(),
                            4,
                        ),
                        SlowPathAbi::Record => (0, 4),
                    };
                    let stack_arguments = (inputs as u32).saturating_sub(argument_registers - fixed_registers);
                    outgoing_bytes = outgoing_bytes.max(8 * stack_arguments);
                    let array_count = layout
                        .array
                        .map_or(Ok(0), |array| self.read_array_count(executable, pc, array))?;
                    let record = match layout.abi {
                        SlowPathAbi::Scalar => 0,
                        SlowPathAbi::ScalarInputs => layout.fields.len() as u32,
                        SlowPathAbi::Record => layout.fields.len() as u32 + array_count,
                    };
                    record_bytes = record_bytes.max(8 * record);
                }
            }
        }
        let record = outgoing_bytes.next_multiple_of(16);
        let exit_index = record + record_bytes;
        let debug_site_index = exit_index + 4;
        let root_frame = exit_index + 8;
        let leave_control = root_frame + 8;
        let after_words = leave_control + 8;
        let dump_bytes = if has_exits {
            8 * (self.gpr_dump_count + self.fpr_dump_count)
        } else {
            0
        };
        // NB: The words of the floating point registers follow those of the general purpose ones.
        let saved_floats = (0..self.graph.blocks.len())
            .flat_map(|block| self.graph.block_nodes(BlockId::from_index(block)))
            .filter(|node| {
                lowering_info::lowering_info(self.graph.node(*node)).clobbers == lowering_info::Clobbers::Unsaved
            })
            .map(|node| self.saved_floats_of(node).len())
            .max()
            .unwrap_or(0);
        let saves_bytes = if needs_saves_area {
            8 * (slow_path_calls::slow_path_saved_registers::<M>().len() + saved_floats) as u32
        } else {
            0
        };
        let spill_bytes = 8 * self.allocation.spill_slot_count;
        // The spill slots come before the register dump, which only code that leaves uses: the nearer an offset is to the
        // stack pointer, the shorter are the instructions on x86-64, and AArch64 pairs only reach 504 bytes.
        // Put the register saves next to the frame pointer on x86-64. Even in functions with
        // many spills, the repeated saves and restores then fit signed byte displacements.
        let (saves, spills, dump, size) = match M::ARCHITECTURE {
            Architecture::X86_64 => {
                let spills = after_words;
                let dump = (spills + spill_bytes).next_multiple_of(16);
                let saves = dump + dump_bytes;
                (saves, spills, dump, saves + saves_bytes)
            }
            Architecture::AArch64 => {
                let saves = after_words;
                let spills = saves + saves_bytes;
                let dump = (spills + spill_bytes).next_multiple_of(16);
                (saves, spills, dump, dump + dump_bytes)
            }
        };
        self.locals = Locals {
            record,
            exit_index,
            debug_site_index,
            root_frame,
            leave_control,
            dump,
            saves,
            spills,
        };

        // NB: JIT code leaves the pinned VM register as it found it (callers
        //     load it, see `entry.rs`) and does not keep the scratch register.
        let mut saved = GprSet::EMPTY.with(self.pinned.frame);
        let mut saved_fprs = FprSet::EMPTY;
        for register in self.allocation.used_registers().iter() {
            match register_of(register) {
                Register::General(register) if M::CALLEE_SAVED_GPRS.contains(register) => {
                    saved = saved.with(register);
                }
                Register::Float(register) if M::CALLEE_SAVED_FPRS.contains(register) => {
                    saved_fprs = saved_fprs.with(register);
                }
                _ => {}
            }
        }
        self.frame = M::frame(saved, saved_fprs, size);
        // NB: The prologue addresses the lowest byte of the frame relative to the stack pointer.
        checked_i32(u64::from(self.frame.caller_stack_offset))?;
        Ok(())
    }

    /// Calls `with` with what the site of kind `kind` for the frame state of
    /// `node` is written from: where the runtime finds each value once the
    /// code reached the site.
    fn with_site_source<T>(&self, node: NodeId, kind: SiteKind, with: impl FnOnce(&SiteSource<'_>) -> T) -> T {
        // NB: A slow path call keeps the registers it saved in the saves
        //     area while it runs, where its exits find them.
        let saves = if let Op::CallSlowPath {
            saves_registers: true, ..
        } = self.graph.node(node).op
        {
            let saved = slow_path_calls::slow_path_saved_registers_of::<M>(self.allocation.node(node));
            let floats = self.saved_floats_of(node).iter().collect::<RegisterList<Fpr>>();
            (
                self.save_slot_offsets(&saved, 0),
                self.save_slot_offsets(&floats, Self::float_saves_start()),
            )
        } else {
            (RegisterList::new(), RegisterList::new())
        };
        with(&SiteSource {
            graph: self.graph,
            allocation: self.allocation,
            node,
            kind,
            stack_slot_offset: &|slot| self.frame_pointer_offset(slot),
            saves: &saves.0,
            float_saves: &saves.1,
            work: self.work,
            embedded: self.embedded,
        })
    }

    /// The offset of the local at `offset` from the frame pointer.
    fn local_frame_pointer_offset(&self, offset: u32) -> i32 {
        let frame_pointer = i64::from(self.frame.caller_stack_offset) - 16;
        i32::try_from(i64::from(offset) - frame_pointer).expect("JIT frames are smaller than 2 GiB")
    }

    /// The `saved` registers of a slow path call, with the frame pointer
    /// offsets of their words in the saves area, which start at word `start`.
    fn save_slot_offsets<R: Copy + Default>(&self, saved: &[R], start: usize) -> RegisterList<(R, i32)> {
        let frame_pointer = i64::from(self.frame.caller_stack_offset) - 16;
        saved
            .iter()
            .enumerate()
            .map(|(index, register)| {
                let from_stack_pointer = i64::from(self.locals.saves) + 8 * (start + index) as i64;
                (
                    *register,
                    i32::try_from(from_stack_pointer - frame_pointer).expect("JIT frames are smaller than 2 GiB"),
                )
            })
            .collect()
    }

    /// The offset of a spill slot from the frame pointer, as exits record it.
    fn frame_pointer_offset(&self, slot: u32) -> i32 {
        let from_stack_pointer = i64::from(self.locals.spills + 8 * slot);
        let frame_pointer = i64::from(self.frame.caller_stack_offset) - 16;
        i32::try_from(from_stack_pointer - frame_pointer).expect("JIT frames are smaller than 2 GiB")
    }

    fn spill_address(&self, slot: u32) -> StoreAddress {
        StoreAddress::outside_heap(Address::new(M::STACK_POINTER, (self.locals.spills + 8 * slot) as i32))
    }

    fn local_address(&self, offset: u32) -> StoreAddress {
        StoreAddress::outside_heap(Address::new(M::STACK_POINTER, offset as i32))
    }

    /// The address of frame slot `index` (a flat operand index).
    fn slot_address(&self, index: u32) -> Result<StoreAddress, CompileFailure> {
        let offset = u64::from(self.runtime.offsets.execution_context_slots) + 8 * u64::from(index);
        Ok(StoreAddress::outside_heap(Address::new(
            self.pinned.frame,
            checked_i32(offset)?,
        )))
    }

    /// The address of the slot `slot` of the frame at `frame` that is the home of a value (see
    /// `regalloc::frame_home()`), which the value's `LoadSlot` addressed already.
    fn frame_home_address(&self, frame: Gpr, slot: u32) -> StoreAddress {
        let offset = u64::from(self.runtime.offsets.execution_context_slots) + 8 * u64::from(slot);
        StoreAddress::outside_heap(Address::new(
            frame,
            i32::try_from(offset).expect("the load of the slot addressed it"),
        ))
    }

    /// Loads the value that the compiled function's frame slot `slot` holds (see `regalloc::frame_home()`) into `dst`
    /// inside the code of a node, where the frame register may hold the innermost frame of the inlined calls the node
    /// published: reads the compiled function's frame from where the entry saved it.
    fn emit_load_frame_home(&mut self, dst: Gpr, slot: u32) {
        let root_frame = self.local_address(self.locals.root_frame);
        self.masm.load64(dst, &root_frame);
        let address = self.frame_home_address(dst, slot);
        self.masm.load64(dst, &address);
    }

    /// `dst = cell`, the address of a cell the code embeds (see `crate::relocation`).
    fn move_cell(&mut self, dst: Gpr, cell: CellId) {
        self.masm.move_cell(dst, CellConstant::address(cell));
    }

    /// `dst = value`, which holds a cell the code embeds if its tag says so (see `crate::relocation`).
    fn move_value(&mut self, dst: Gpr, value: u64) {
        if self.cell_encoding.is_cell_value(value) {
            self.masm.move_cell(dst, CellConstant::value(value));
        } else {
            self.masm.move_imm64(dst, value);
        }
    }

    /// The constant `bits` of `repr` as a cell the code embeds, if it is one: a value whose tag says so, or a pointer
    /// that is the address of one of them. A pointer elsewhere, such as into a cell that never moves, is plain bits.
    fn constant_cell(&self, bits: u64, repr: Repr) -> Option<CellConstant> {
        match repr {
            Repr::Tagged if self.cell_encoding.is_cell_value(bits) => Some(CellConstant::value(bits)),
            Repr::Pointer => {
                let cell = CellId::from_address(bits);
                self.embedded.index_of(cell).map(|_| CellConstant::address(cell))
            }
            _ => None,
        }
    }

    /// `dst = bits`, a constant of `repr` (see `Location::Constant`).
    fn move_constant(&mut self, dst: Gpr, bits: u64, repr: Repr) {
        match self.constant_cell(bits, repr) {
            Some(cell) => self.masm.move_cell(dst, cell),
            None => self.masm.move_imm64(dst, bits),
        }
    }

    /// Stores the constant `bits` of `repr`, like `move_constant()`.
    fn store_constant(&mut self, address: &StoreAddress, bits: u64, repr: Repr) {
        match self.constant_cell(bits, repr) {
            Some(cell) => self.masm.store_cell64(address, cell),
            None => self.masm.store_imm64(address, bits),
        }
    }

    /// Stores `value`, like `move_value()`.
    fn store_value(&mut self, address: &StoreAddress, value: u64) {
        if self.cell_encoding.is_cell_value(value) {
            self.masm.store_cell64(address, CellConstant::value(value));
        } else {
            self.masm.store_imm64(address, value);
        }
    }

    /// Compares `lhs` with `value`, like `move_value()`.
    fn branch64_value(&mut self, condition: Condition, lhs: Gpr, value: u64, target: Label) {
        if self.cell_encoding.is_cell_value(value) {
            self.masm
                .branch64_cell(condition, lhs, CellConstant::value(value), target);
        } else {
            self.masm.branch64_imm(condition, lhs, value as i64, target);
        }
    }

    /// Tests two tagged values for equality. Either operand can come first in the comparison.
    fn branch_on_tagged_equality(&mut self, condition: Condition, lhs: Gpr, node: NodeId, index: usize, target: Label) {
        debug_assert!(matches!(condition, Condition::Equal | Condition::NotEqual));
        if let Some(address) = self.input_address(node, index) {
            self.masm.branch64_memory(condition, &address, lhs, target);
            return;
        }
        match self.input_value(node, index) {
            InputValue::Register(rhs) => self.masm.branch64(condition, lhs, rhs, target),
            InputValue::Constant(bits) => self.branch64_value(condition, lhs, bits, target),
        }
    }

    fn frame_field(&self, offset: u32) -> StoreAddress {
        StoreAddress::outside_heap(Address::new(self.pinned.frame, offset as i32))
    }

    /// The instruction at `pc` of executable `executable`.
    fn decoded(&mut self, executable: u32, pc: u32) -> Result<DecodedInstruction<'a>, CompileFailure> {
        if let Some(decoded) = self.decoded_instructions.get(&(executable, pc)) {
            return Ok(*decoded);
        }
        let bytecode = &self.snapshot[self.snapshot.executables[executable as usize].bytecode];
        let decoded = decode_instruction(bytecode, pc, self.work).map_err(|_| CompileFailure::InvalidBytecode {
            pc,
            reason: "undecodable instruction",
        })?;
        self.decoded_instructions.insert((executable, pc), decoded);
        Ok(decoded)
    }

    /// How many elements the array of the instruction at `pc` of executable `executable` holds.
    fn read_array_count(
        &self,
        executable: u32,
        pc: u32,
        array: crate::bytecode::SlowPathArray,
    ) -> Result<u32, CompileFailure> {
        Ok(u32::from(self.read_u8(executable, pc, array.count_offset)?))
    }

    /// The byte at `offset` in the instruction at `pc` of executable `executable`.
    fn read_u8(&self, executable: u32, pc: u32, offset: u32) -> Result<u8, CompileFailure> {
        let at = (pc + offset) as usize;
        let byte = self.snapshot[self.snapshot.executables[executable as usize].bytecode]
            .get(at)
            .ok_or(CompileFailure::InvalidBytecode {
                pc,
                reason: "field outside the bytecode",
            })?;
        Ok(*byte)
    }

    /// The operand at `offset` in the instruction at `pc` of executable `executable`, `Operand::INVALID` if absent.
    fn read_operand(&self, executable: u32, pc: u32, offset: u32) -> Result<u32, CompileFailure> {
        let byte = self.read_u8(executable, pc, offset)?;
        Ok(crate::bytecode::Operand::raw_from_byte(byte))
    }

    // Prologue and tails.

    fn annotate(&mut self, annotation: CodeAnnotation) {
        if let Some(annotations) = &mut self.annotations {
            let offset = u32::try_from(self.masm.offset()).expect("code fits in 4 GiB");
            annotations.push((offset, annotation));
        }
        self.emitting = match annotation {
            CodeAnnotation::Node(node) | CodeAnnotation::Deferred(node) => Some(node),
            _ => None,
        };
    }

    fn emit_prologue(&mut self) {
        self.annotate(CodeAnnotation::Prologue);
        let frame = self.frame;

        // Exit to the interpreter (which runs the function on its own stack,
        // and reports overflows of that) if the frame would go below the
        // native stack limit. This is checked before the prologue moves the
        // stack pointer or stores anything: a large frame could otherwise
        // skip past the guard page at the end of the stack.
        // NB: JIT code does not keep the pinned scratch register.
        let lowest = self.pinned.scratch;
        let frame_bottom = Address::new(M::STACK_POINTER, -(frame.caller_stack_offset as i32));
        self.masm.load_effective_address(lowest, &frame_bottom);
        let limit = Address::new(self.pinned.vm, self.runtime.offsets.vm_jit_native_stack_limit as i32);
        let entry_overflow = self.entry_overflow;
        self.masm
            .branch64_memory(Condition::Above, &limit, lowest, entry_overflow);

        self.masm.emit_prologue(&frame);
        // NB: The VM is in its pinned register already.
        self.masm.move64(self.pinned.frame, M::ARGUMENT_GPRS[1]);
        // Note that the executable was entered, like the interpreter's Enter does.
        // NB: Only a collection makes the count nonzero, so the store is rare. Storing on every entry made deeply
        //     recursive code 15% slower.
        let offsets = self.runtime.offsets;
        if offsets.executable_idle_collection_count != 0 {
            let executable = self.pinned.scratch;
            self.masm.load64(
                executable,
                &Address::new(self.pinned.frame, offsets.execution_context_executable as i32),
            );
            let idle_collection_count = StoreAddress::without_cells(Address::new(
                executable,
                offsets.executable_idle_collection_count as i32,
            ));
            let entered = self.masm.new_label();
            self.masm
                .branch_test8_memory(Condition::Zero, &idle_collection_count, u8::MAX, entered);
            self.masm.store_imm8(&idle_collection_count, 0);
            self.masm.bind(entered);
        }
        let root_frame = self.local_address(self.locals.root_frame);
        self.masm.store64(&root_frame, self.pinned.frame);
        if self.has_debug_sites {
            let debug_site_index = self.local_address(self.locals.debug_site_index);
            self.masm.store_imm32(&debug_site_index, NO_SITE);
            let frame_pointer = self.frame_field(offsets.execution_context_jit_frame_pointer_low_half);
            self.masm.store32(&frame_pointer, M::FRAME_POINTER);
        }

        // Materializing the frames of inlined calls must not run out of
        // interpreter stack, so exit if they would not all fit.
        if self.graph.materialized_frame_bytes != 0 {
            let resume = self.entry_resume;
            let offsets = self.runtime.offsets;
            let top = M::RETURN_GPRS[1];
            self.masm.load64(
                top,
                &Address::new(self.pinned.vm, offsets.vm_interpreter_stack_top as i32),
            );
            self.masm
                .add64_imm(top, top, self.graph.materialized_frame_bytes as i64);
            let limit = Address::new(self.pinned.vm, offsets.vm_interpreter_stack_limit as i32);
            self.masm.branch64_memory(Condition::Below, &limit, top, resume);
        }
    }

    fn emit_return(&mut self, status: JitStatus) {
        self.masm.move_imm32(M::RETURN_GPRS[1], status as u32);
        let frame = self.frame;
        self.masm.emit_epilogue(&frame);
        self.masm.ret();
    }

    fn emit_tails(&mut self) {
        self.annotate(CodeAnnotation::Tail("return Resume"));
        let resume = self.resume;
        // NB: The interpreter runs a frame that resumes before it ran, which
        //     must be the running one.
        let entry_resume = self.entry_resume;
        self.masm.bind(entry_resume);
        self.emit_publish_frame();
        self.masm.bind(resume);
        self.masm.move_imm32(M::RETURN_GPRS[0], 0);
        self.emit_return(JitStatus::Resume);

        // NB: No frame is set up here, so the frame is still in its argument
        //     register.
        self.annotate(CodeAnnotation::Tail("return Resume before the prologue"));
        let entry_overflow = self.entry_overflow;
        self.masm.bind(entry_overflow);
        self.emit_publish_frame_from(M::ARGUMENT_GPRS[1]);
        self.masm.move_imm32(M::RETURN_GPRS[0], 0);
        self.masm.move_imm32(M::RETURN_GPRS[1], JitStatus::Resume as u32);
        self.masm.ret();

        self.annotate(CodeAnnotation::Tail("return ExitInterpreter"));
        let exit_interpreter = self.exit_interpreter;
        self.masm.bind(exit_interpreter);
        self.masm.move_imm32(M::RETURN_GPRS[0], 0);
        self.emit_return(JitStatus::ExitInterpreter);

        let leave_stubs = self.leave_stubs.take();
        if !leave_stubs.is_empty() {
            self.annotate(CodeAnnotation::Tail("slow paths that did not continue"));
        }
        let mut writes_leave_frames = false;
        let mut plain_leaves = ZoneVec::new_in(self.work);
        for stub in leave_stubs {
            writes_leave_frames |= stub.leave_frame.is_some();
            match stub.leave_frame {
                Some(node) if self.only_writes_frame_state(&stub, node) => {
                    plain_leaves.push((stub.label, node, SiteKind::Leave));
                }
                _ => self
                    .emit_leave_stub(stub)
                    .expect("outputs of slow paths have valid slots"),
            }
        }
        self.emit_site_table(&plain_leaves, self.leave_tail);
        if writes_leave_frames {
            self.emit_leave_tail();
        }
        if !self.exit_site_stubs.is_empty() {
            self.annotate(CodeAnnotation::Tail("exit sites"));
        }
        let mut exits = ZoneVec::new_in(self.work);
        exits.extend(
            self.exit_site_stubs
                .take()
                .into_iter()
                .map(|(label, node, kind)| (label, node, SiteKind::Exit(kind))),
        );
        self.emit_site_table(&exits, self.exit_stub);
        if !self.sites.is_empty() {
            self.emit_exit_stub();
        }
    }

    /// Whether all that `stub` does is to write the frame state of `node`.
    fn only_writes_frame_state(&mut self, stub: &LeaveStub<'a>, node: NodeId) -> bool {
        // NB: The code of a leave in a handler starts with that of the handler (see `emit_catch_in_frame()`).
        stub.input_outputs.is_empty()
            && (!stub.leave_arguments.is_empty() || matches!(self.catch_entry_of(node), Ok(None)))
    }

    /// Emits the code of `leaves`, which adds their sites and goes to `target` with the index of the site.
    fn emit_site_table(&mut self, leaves: &[(Label, NodeId, SiteKind)], target: Label) {
        let first_index = u32::try_from(self.sites.len()).expect("site count fits in u32");
        let mut labels = ZoneVec::with_capacity_in(leaves.len(), self.work);
        for (label, node, kind) in leaves {
            labels.push(*label);
            self.sites.push((*node, *kind));
        }
        let annotations = &mut self.annotations;
        self.masm
            .jumps_passing_indices(&labels, first_index, target, &mut |masm, position| {
                let Some(annotations) = annotations else {
                    return;
                };
                let offset = u32::try_from(masm.offset()).expect("code fits in 4 GiB");
                let annotation = CodeAnnotation::Exit {
                    index: first_index + position as u32,
                    node: leaves[position].1,
                };
                annotations.push((offset, annotation));
            });
        self.emitting = None;
    }

    /// Registers an exit of `node` (with its frame state) and returns the
    /// label its checks branch to when they fail.
    fn exit_site(&mut self, node: NodeId) -> Label {
        let kind = if self.graph.speculatively_hoisted.contains(&node) {
            ExitKind::Hoisted
        } else {
            self.graph.node(node).op.exit_kind().expect("the node can exit")
        };
        let label = self.masm.new_label();
        self.exit_site_stubs.push((label, node, kind));
        label
    }

    /// With `StressOptions::exit_countdown`, counts the countdown down at
    /// the start of a node that can exit and takes the node's exit when it
    /// reaches 0. Its inputs and every value of its frame state are where
    /// the exit expects them here, before the node did anything.
    fn emit_stress_exit(&mut self, node: NodeId) {
        let countdown = self.stress.exit_countdown;
        let data = self.graph.node(node);
        if countdown == 0
            || data.frame_state.is_none()
            || matches!(data.op, Op::Exit { .. })
            || data.op.exit_kind().is_none()
        {
            return;
        }
        let exit = self.exit_site(node);
        let scratch = self.pinned.scratch;
        self.masm.move_imm64(scratch, countdown);
        let address = StoreAddress::outside_heap(Address::new(scratch, 0));
        self.masm.add32_to_memory_imm(&address, -1);
        self.masm.branch32_memory_imm(Condition::Equal, &address, 0, exit);
    }

    /// Has a debugger find the values of the frame state of `node`, which runs other code, while that code runs.
    fn emit_debug_site(&mut self, node: NodeId) -> Result<(), CompileFailure> {
        let index = u32::try_from(self.sites.len()).expect("site count fits in u32");
        self.sites.push((node, SiteKind::Suspended));
        let address = self.local_address(self.locals.debug_site_index);
        self.masm.store_imm32(&address, index);
        // NB: Most values that live across other code are in memory already.
        let registers = self.with_site_source(node, SiteKind::Suspended, |site| {
            site.registers()
                .map(|registers| ZoneVec::from_iter_in(registers, self.work))
        })?;
        for (register, repr) in registers {
            if repr == Repr::Float64 {
                let offset = self.locals.dump + 8 * (self.gpr_dump_count + u32::from(register));
                let address = self.local_address(offset);
                self.masm.store_double(&address, Fpr(register));
            } else {
                let address = self.local_address(self.locals.dump + 8 * u32::from(register));
                self.masm.store64(&address, Gpr(register));
            }
        }
        Ok(())
    }

    /// Dumps every register, calls `libjs_jit_exit(VM*, ExecutionContext*,
    /// u32 exit_index, RegisterDump const*)` and returns `Resume`.
    fn emit_exit_stub(&mut self) {
        // NB: The last exit site falls through to the stub, unless an annotation keeps the offset after it.
        let exit_stub = self.exit_stub;
        self.masm.bind(exit_stub);
        self.annotate(CodeAnnotation::Tail("exit stub (shared by all exits)"));
        self.emit_store_passed_exit_index();
        self.emit_exit_runtime_call();
        self.masm.move_imm32(M::RETURN_GPRS[0], 0);
        self.emit_return(JitStatus::Resume);
    }

    /// Writes the frame state of the leave whose index was passed, with `libjs_jit_exit()`, then leaves like any slow
    /// path that did not continue, with the control word that is in the first return register.
    fn emit_leave_tail(&mut self) {
        // NB: The last leave falls through to the stub, unless an annotation keeps the offset after it.
        let leave_tail = self.leave_tail;
        self.masm.bind(leave_tail);
        self.annotate(CodeAnnotation::Tail("leave stub (shared by all leaves)"));
        self.emit_store_passed_exit_index();
        // NB: Nothing runs the frame again once the interpreter is to exit, which needs no frame state.
        let exit_interpreter = self.exit_interpreter;
        self.masm
            .branch64_imm(Condition::LessThan, M::RETURN_GPRS[0], 0, exit_interpreter);
        let control = self.local_address(self.locals.leave_control);
        self.masm.store64(&control, M::RETURN_GPRS[0]);
        self.emit_exit_runtime_call();
        let control = self.local_address(self.locals.leave_control);
        self.masm.load64(M::RETURN_GPRS[0], &control);
        self.leave_arguments.clear();
        self.emit_leave_after_slow_path();
    }

    /// Stores the index of the exit or leave site that jumped to the stub here into the locals.
    fn emit_store_passed_exit_index(&mut self) {
        let address = self.local_address(self.locals.exit_index);
        self.masm.store_passed_index(&address);
    }

    /// Dumps every register and calls `libjs_jit_exit()` with the exit
    /// index in the locals.
    fn emit_exit_runtime_call(&mut self) {
        self.emit_register_dump();
        // NB: The compiled function's frame, which is not the running one
        //     while frames of inlined calls are pushed.
        let arguments = M::ARGUMENT_GPRS;
        let root_frame = self.local_address(self.locals.root_frame);
        self.masm.load64(arguments[1], &root_frame);
        let exit_index = self.local_address(self.locals.exit_index);
        self.masm.load32(arguments[2], &exit_index);
        let dump = self.local_address(self.locals.dump);
        self.masm.load_effective_address(arguments[3], &dump);
        self.masm.move64(arguments[0], self.pinned.vm);
        self.masm.call_absolute(self.runtime.jit_exit);
    }

    /// Stores every register into the register dump in the locals, where
    /// sites find the values in registers (see `RegisterDump`). Clobbers the
    /// pinned scratch register.
    fn emit_register_dump(&mut self) {
        // NB: The dump may be far from the stack pointer. Once the scratch register is in the dump, it holds the address
        //     of the dump, so that the offsets of the other registers are small.
        let base = self.pinned.scratch;
        let base_slot = self.local_address(self.locals.dump + 8 * u32::from(base.0));
        self.masm.store64(&base_slot, base);
        let dump = self.local_address(self.locals.dump);
        self.masm.load_effective_address(base, &dump);
        match self.runtime.register_dump_stub {
            0 => self.emit_store_registers_in_dump(),
            stub => self.masm.call_absolute(stub),
        }
    }

    /// Stores every register but the pinned scratch register into the register dump whose address that one holds.
    fn emit_store_registers_in_dump(&mut self) {
        let base = self.pinned.scratch;
        for encoding in 0..self.gpr_dump_count {
            let register = Gpr(encoding as u8);
            if register == M::STACK_POINTER || register == base || M::SCRATCH_GPRS.contains(register) {
                continue;
            }
            let address = StoreAddress::outside_heap(Address::new(base, 8 * encoding as i32));
            self.masm.store64(&address, register);
        }
        for encoding in 0..self.fpr_dump_count {
            let register = Fpr(encoding as u8);
            if M::SCRATCH_FPRS.contains(register) {
                continue;
            }
            let address = StoreAddress::outside_heap(Address::new(base, 8 * (self.gpr_dump_count + encoding) as i32));
            self.masm.store_double(&address, register);
        }
    }

    /// Emits an entry point for every on-stack replacement entry block:
    /// the prologue, then a jump to the block.
    fn emit_osr_entries(&mut self) -> ZoneVec<'a, (u32, u32)> {
        let mut entries = ZoneVec::with_capacity_in(self.graph.osr_entries.len(), self.work);
        for (pc, block) in &self.graph.osr_entries {
            let offset = u32::try_from(self.masm.offset()).expect("code fits in 4 GiB");
            self.emit_prologue();
            let label = self.label(*block);
            self.masm.jump(label);
            entries.push((*pc, offset));
        }
        entries
    }

    // Blocks and nodes.

    /// The block emitted after the one being emitted.
    fn next_block(&self) -> Option<BlockId> {
        self.next_blocks[self.block.index()]
    }

    fn jump_to(&mut self, target: BlockId) {
        let target = self.landing_blocks[target.index()];
        if self.next_block() != Some(target) {
            let label = self.block_labels[target.index()];
            self.masm.jump(label);
        }
    }

    fn label(&self, block: BlockId) -> Label {
        self.block_labels[self.landing_blocks[block.index()].index()]
    }

    fn emit_int32_switch(&mut self, node: NodeId, cases: &[i32], targets: &[BlockId]) {
        let value = self.input(node, 0);
        let (default, targets) = targets.split_last().expect("a switch has a default target");
        self.emit_int32_cases(value, cases, targets, *default);
        self.jump_to(*default);
    }

    /// Jumps to the one of `targets` for the one of `cases`, which are in ascending order, that `value` equals. Jumps
    /// to `default` or falls through if it equals none.
    fn emit_int32_cases(&mut self, value: Gpr, cases: &[i32], targets: &[BlockId], default: BlockId) {
        /// Up to this many cases are compared with one after the other.
        const MAX_COMPARED_CASES: usize = 4;

        /// How many values a jump table may have for each case. A comparison and its branch take about 10 bytes, and a
        /// table 4 bytes for each value and 25 for the code that uses it.
        const MAX_VALUES_PER_CASE: i64 = 5;

        /// Whether a jump table for `cases` is worth its size.
        fn is_dense(cases: &[i32]) -> bool {
            let [first, .., last] = cases else {
                return false;
            };
            let range = i64::from(*last) - i64::from(*first) + 1;
            cases.len() > MAX_COMPARED_CASES && range <= MAX_VALUES_PER_CASE * cases.len() as i64
        }

        if is_dense(cases) {
            let first = cases[0];
            let default = self.label(default);
            let length = cases[cases.len() - 1].abs_diff(first) as usize + 1;
            let mut labels = ZoneVec::from_elem_in(default, length, self.work);
            for (case, target) in cases.iter().zip(targets) {
                labels[case.abs_diff(first) as usize] = self.label(*target);
            }
            self.masm.jump_through_table(value, first, &labels, default);
            return;
        }
        if cases.len() <= MAX_COMPARED_CASES {
            for (case, target) in cases.iter().zip(targets) {
                let label = self.label(*target);
                self.masm.branch32_imm(Condition::Equal, value, *case, label);
            }
            return;
        }
        // NB: Cases without a wide gap between them are dense, so splitting at those gaps leaves tables where they can
        //     be, and splitting at the one closest to the middle keeps the search short.
        let middle = cases.len() / 2;
        let split = (1..cases.len())
            .filter(|index| i64::from(cases[*index]) - i64::from(cases[index - 1]) > MAX_VALUES_PER_CASE)
            .min_by_key(|index| index.abs_diff(middle))
            .expect("more cases than are compared, without a wide gap, are dense");
        let upper = self.masm.new_label();
        self.masm
            .branch32_imm(Condition::GreaterThanOrEqual, value, cases[split], upper);
        self.emit_int32_cases(value, &cases[..split], &targets[..split], default);
        // NB: The code of a table does not fall through.
        if !is_dense(&cases[..split]) {
            let default = self.label(default);
            self.masm.jump(default);
        }
        self.masm.bind(upper);
        self.emit_int32_cases(value, &cases[split..], &targets[split..], default);
    }

    fn emit_block(&mut self, block: BlockId) -> Result<(), CompileFailure> {
        self.block = block;
        self.annotate(CodeAnnotation::Block(block));
        let label = self.label(block);
        self.masm.bind(label);
        let block_data = self.graph.block(block);
        // Phis in registers that need their spill slots get them here.
        for phi in &block_data.phis {
            if let (Some(Location::Register(register)), Some(slot)) = (
                self.allocation.output(*phi),
                crate::regalloc::phi_spill_store(self.graph, self.allocation, *phi),
            ) {
                self.emit_move(&Move {
                    from: Location::Register(register),
                    to: Location::Stack(slot),
                });
            }
        }
        let fused = fused_probe_branch(self.graph, self.allocation, block);
        let fused_comparison = fused_comparison_branch(self.graph, self.allocation, block);
        for node in &block_data.body {
            if let Some((_, failure, _)) = fused
                && Some(node) == block_data.body.last()
            {
                self.fused_probe_failure = Some(self.label(failure));
            }
            if Some(node) == block_data.body.last() {
                self.fused_comparison = fused_comparison;
            }
            self.emit_node(*node)?;
        }
        if let Some((control, _, success)) = fused {
            self.annotate(CodeAnnotation::Node(control));
            self.jump_to(success);
            return Ok(());
        }
        if fused_comparison.is_some() {
            return Ok(());
        }
        let end_moves = self.allocation.block_end_moves(block);
        if !end_moves.is_empty() {
            self.annotate(CodeAnnotation::BlockEndMoves);
        }
        for m in end_moves {
            self.emit_move(m);
        }
        self.emit_node(self.graph.control_id(block))
    }

    fn emit_move(&mut self, m: &Move) {
        match (m.from, m.to) {
            (Location::Register(from), Location::Register(to)) => match (register_of(from), register_of(to)) {
                (Register::General(from), Register::General(to)) => self.masm.move64(to, from),
                (Register::Float(from), Register::Float(to)) => self.masm.move_double(to, from),
                _ => unreachable!("moves stay within a register class"),
            },
            (Location::Register(from), Location::Stack(to)) => {
                let address = self.spill_address(to);
                match register_of(from) {
                    Register::General(from) => self.masm.store64(&address, from),
                    Register::Float(from) => self.masm.store_double(&address, from),
                }
            }
            (Location::Stack(from), Location::Register(to)) => {
                let address = self.spill_address(from);
                match register_of(to) {
                    Register::General(to) => self.masm.load64(to, &address),
                    Register::Float(to) => self.masm.load_double(to, &address),
                }
            }
            (Location::Stack(from), Location::Stack(to)) => {
                let from = self.spill_address(from);
                let to = self.spill_address(to);
                self.masm.load64(self.pinned.scratch, &from);
                self.masm.store64(&to, self.pinned.scratch);
            }
            (Location::Constant(bits, repr), Location::Register(to)) => match register_of(to) {
                Register::General(to) => self.move_constant(to, bits, repr),
                Register::Float(to) => self.masm.move_double_imm(to, f64::from_bits(bits)),
            },
            (Location::Constant(bits, repr), Location::Stack(to)) => {
                let address = self.spill_address(to);
                self.store_constant(&address, bits, repr);
            }
            // NB: Between nodes, the frame register holds the compiled function's frame.
            (Location::Frame(slot), Location::Register(to)) => {
                let Register::General(to) = register_of(to) else {
                    unreachable!("values loaded from frame slots are tagged");
                };
                let address = self.frame_home_address(self.pinned.frame, slot);
                self.masm.load64(to, &address);
            }
            (Location::Frame(slot), Location::Stack(to)) => {
                let from = self.frame_home_address(self.pinned.frame, slot);
                let to = self.spill_address(to);
                self.masm.load64(self.pinned.scratch, &from);
                self.masm.store64(&to, self.pinned.scratch);
            }
            (_, Location::Constant(..) | Location::Frame(_)) => {
                unreachable!("moves never write constants or frame slots")
            }
        }
    }

    /// The address of an input that can stay in its slot, if it is in one.
    fn input_address(&self, node: NodeId, index: usize) -> Option<Address> {
        match self.allocation.inputs(node)[index] {
            Location::Stack(slot) => Some(*self.spill_address(slot)),
            Location::Frame(slot) => {
                // The frame register must still hold the compiled function's frame.
                debug_assert!(!self.publishes_frames(node));
                Some(*self.frame_home_address(self.pinned.frame, slot))
            }
            Location::Register(_) | Location::Constant(..) => None,
        }
    }

    fn input(&self, node: NodeId, index: usize) -> Gpr {
        match self.allocation.inputs(node)[index] {
            Location::Register(register) => match register_of(register) {
                Register::General(register) => register,
                Register::Float(_) => unreachable!("float64 inputs are read with `float_input()`"),
            },
            _ => unreachable!("inputs are in registers"),
        }
    }

    /// Input `index` of `node`, a `Repr::Float64` value.
    fn float_input(&self, node: NodeId, index: usize) -> Fpr {
        match self.allocation.inputs(node)[index] {
            Location::Register(register) => match register_of(register) {
                Register::Float(register) => register,
                Register::General(_) => unreachable!("only float64 inputs are in floating point registers"),
            },
            _ => unreachable!("inputs are in registers"),
        }
    }

    /// The output register of `node`, a `Repr::Float64` value.
    fn float_output(&self, node: NodeId) -> Fpr {
        match self.allocation.output(node) {
            Some(Location::Register(register)) => match register_of(register) {
                Register::Float(register) => register,
                Register::General(_) => unreachable!("only float64 values are in floating point registers"),
            },
            _ => unreachable!("the node has a register output"),
        }
    }

    /// Input `index` of `node`: in a register, or a constant for inputs that
    /// may be immediates.
    fn input_value(&self, node: NodeId, index: usize) -> InputValue {
        match self.allocation.inputs(node)[index] {
            Location::Register(register) => match register_of(register) {
                Register::General(register) => InputValue::Register(register),
                Register::Float(_) => unreachable!("float64 inputs are read with `float_input()`"),
            },
            Location::Constant(bits, _) => InputValue::Constant(bits),
            Location::Stack(_) | Location::Frame(_) => unreachable!("inputs are in registers or constants"),
        }
    }

    fn output(&self, node: NodeId) -> Gpr {
        match self.allocation.output(node) {
            Some(Location::Register(register)) => match register_of(register) {
                Register::General(register) => register,
                Register::Float(_) => unreachable!("float64 outputs are written with `float_output()`"),
            },
            _ => unreachable!("the node has a register output"),
        }
    }

    fn emit_node(&mut self, node_id: NodeId) -> Result<(), CompileFailure> {
        self.annotate(CodeAnnotation::Node(node_id));
        let allocation = self.allocation.node(node_id);
        for m in allocation.moves_before {
            self.emit_move(m);
        }
        let node = self.graph.node(node_id);
        self.emit_stress_exit(node_id);
        if self.has_debug_sites && has_debug_site(node) {
            self.emit_debug_site(node_id)?;
        }
        if self.graph.has_virtual_arguments {
            self.find_virtual_arguments_slots(node_id);
        }
        self.leave_frame = self.leave_frame_of(node_id);
        match &node.op {
            Op::Constant(_) | Op::Phi | Op::VirtualObject { .. } | Op::Refine { .. } => {
                unreachable!("constants, phis, virtual objects and refinements have no code")
            }
            Op::AssumeLegacyArgumentsUnread => unreachable!("escape analysis resolves legacy arguments guards"),
            Op::LoadSlot { slot } => {
                let address = self.slot_address(*slot)?;
                self.masm.load64(self.output(node_id), &address);
            }
            Op::StoreSlot { slot } => self.emit_store_slot(node_id, *slot)?,
            Op::InitializeFrame => self.emit_initialize_frame(node_id)?,
            Op::EnsureFrameInitialized => {
                self.emit_ensure_frame_initialized(node_id)?;
            }
            Op::PublishFrame => self.emit_publish_frame(),
            Op::LoadOuterEnvironment => {
                // NB: The environments static coordinates walk through have outer environments.
                let (output, input) = (self.output(node_id), self.input(node_id, 0));
                let outer = Address::new(input, self.runtime.layout.environment_outer as i32);
                self.emit_load_compressed_cell(output, &outer);
            }
            Op::LoadEnvironmentBinding { index } | Op::LoadImmutableEnvironmentBinding { index } => {
                let (output, input) = (self.output(node_id), self.input(node_id, 0));
                let values = Address::new(input, self.runtime.layout.declarative_environment_binding_values as i32);
                self.masm.load64(output, &values);
                self.masm
                    .load64(output, &Address::new(output, checked_i32(8 * u64::from(*index))?));
            }
            Op::StoreEnvironmentBinding { index } => {
                let environment = self.input(node_id, 0);
                let values = self.temp(node_id, 0);
                self.masm.load64(
                    values,
                    &Address::new(
                        environment,
                        self.runtime.layout.declarative_environment_binding_values as i32,
                    ),
                );
                let slot = Address::new(values, checked_i32(8 * u64::from(*index))?);
                self.store_input_in_cell(&slot, node_id, 1);
            }
            Op::BoxCell => {
                let (output, input) = (self.output(node_id), self.input(node_id, 0));
                self.box_cell(output, input);
            }
            Op::SetLexicalEnvironment | Op::SetLexicalAndVariableEnvironment => {
                let output = self.output(node_id);
                self.emit_unbox_cell(output, self.input(node_id, 0));
                let offsets = self.runtime.offsets;
                self.masm
                    .store64(&self.frame_field(offsets.execution_context_lexical_environment), output);
                if matches!(node.op, Op::SetLexicalAndVariableEnvironment) {
                    self.masm.store64(
                        &self.frame_field(offsets.execution_context_variable_environment),
                        output,
                    );
                }
            }
            Op::Suspend { continuation, kind } => {
                let offsets = self.runtime.offsets;
                self.masm.store_imm32(
                    &self.frame_field(offsets.execution_context_yield_continuation),
                    *continuation,
                );
                self.masm
                    .store_imm8(&self.frame_field(offsets.execution_context_suspend_kind), *kind as u8);
            }
            Op::KeepOwnEnvironments => {
                let (scratch, function, without_function) =
                    (self.pinned.scratch, self.temp(node_id, 0), self.masm.new_label());
                let offsets = self.runtime.offsets;
                self.masm
                    .load64(function, &self.frame_field(offsets.execution_context_function));
                self.masm
                    .branch_test64(Condition::Zero, function, u64::MAX, without_function);
                self.emit_load_function_private_environment(scratch, function);
                self.masm.store64(
                    &self.frame_field(offsets.execution_context_private_environment),
                    scratch,
                );
                // NB: The variable environment of a frame starts out as its lexical environment.
                self.masm.load64(
                    scratch,
                    &self.frame_field(offsets.execution_context_lexical_environment),
                );
                self.masm.store64(
                    &self.frame_field(offsets.execution_context_variable_environment),
                    scratch,
                );
                self.masm.bind(without_function);
            }
            Op::LeavePrivateEnvironment => {
                let scratch = self.pinned.scratch;
                let field = self.frame_field(self.runtime.offsets.execution_context_private_environment);
                self.masm.load64(scratch, &field);
                self.emit_load_nullable_compressed_cell(
                    scratch,
                    &Address::new(scratch, self.runtime.offsets.private_environment_outer as i32),
                );
                self.masm.store64(&field, scratch);
            }
            Op::IsCallable => self.emit_is_callable(node_id),
            Op::CheckClosure { shared_data } => {
                let exit = self.exit_site(node_id);
                let (value, function) = (self.input(node_id, 0), self.temp(node_id, 0));
                self.emit_closure_check(value, *shared_data, function, exit);
            }
            Op::LoadFunctionEnvironment { private } => {
                let (output, function) = (self.output(node_id), self.input(node_id, 0));
                let offsets = self.runtime.offsets;
                if *private {
                    // NB: The output may be in the register of the function.
                    let scratch = self.pinned.scratch;
                    self.emit_load_function_private_environment(scratch, function);
                    self.masm.move64(output, scratch);
                } else {
                    // NB: ECMAScript functions always have an environment.
                    let address = Address::new(function, offsets.ecmascript_function_environment as i32);
                    self.emit_load_compressed_cell(output, &address);
                }
            }
            Op::CellAddress => {
                let (output, input) = (self.output(node_id), self.input(node_id, 0));
                self.emit_unbox_cell(output, input);
            }
            Op::CheckInt32 => self.emit_check_int32(node_id),
            Op::CheckFloat64Int32 => self.emit_check_float64_int32(node_id),
            Op::CheckNumber => self.emit_check_number(node_id),
            Op::CheckNoAlias => {
                let exit = self.exit_site(node_id);
                self.branch_on_tagged_equality(Condition::Equal, self.input(node_id, 1), node_id, 0, exit);
            }
            Op::CheckIdentityComparable => self.emit_check_identity_comparable(node_id),
            Op::BoxInt32 => {
                let (output, input) = (self.output(node_id), self.input(node_id, 0));
                self.emit_box_int32(output, input);
            }
            Op::BoxBool => {
                let (output, input) = (self.output(node_id), self.input(node_id, 0));
                self.emit_box_bool(output, input);
            }
            Op::Int32Binary { op } => self.emit_int32_binary(node_id, *op),
            Op::Int32WrappingBinary { op } => self.emit_int32_wrapping_binary(node_id, *op),
            Op::Int32Compare { comparison } => self.emit_int32_compare(node_id, *comparison),
            Op::CheckElements { kind } => self.emit_check_elements(node_id, *kind),
            Op::CheckTypedArray => self.emit_check_typed_array(node_id),
            Op::CheckArray => self.emit_check_array(node_id),
            Op::CheckDate => self.emit_check_date(node_id),
            Op::LoadProxyHandler | Op::LoadProxyTarget => {
                let exit = self.exit_site(node_id);
                let (proxy, output) = (self.input(node_id, 0), self.output(node_id));
                let layout = self.runtime.layout;
                let offset = match node.op {
                    Op::LoadProxyHandler => layout.proxy_handler,
                    Op::LoadProxyTarget => layout.proxy_target,
                    _ => unreachable!(),
                };
                self.emit_load_compressed_cell_or_branch(output, &Address::new(proxy, offset as i32), exit);
                self.box_object(output);
            }
            Op::LoadDateValue => self.emit_load_date_value(node_id),
            Op::CheckPropertyAbsenceCacheable => {
                let exit = self.exit_site(node_id);
                let (value, object) = (self.input(node_id, 0), self.temp(node_id, 0));
                let scratch = self.pinned.scratch;
                self.branch_on_tag(Condition::NotEqual, value, value::OBJECT_TAG, scratch, exit);
                self.emit_unbox_cell(object, value);
                self.branch_unless_cacheable_for_property_absence(object, exit);
            }
            Op::CheckNonNegativeInt32 | Op::CheckUint32IsInt32 => {
                let exit = self.exit_site(node_id);
                self.masm
                    .branch32_imm(Condition::LessThan, self.input(node_id, 0), 0, exit);
            }
            Op::CheckTypedArrayLength => {
                let exit = self.exit_site(node_id);
                self.masm
                    .branch32_imm(Condition::LessThanOrEqual, self.input(node_id, 0), 0, exit);
            }
            Op::LoadTypedArrayLength => self.emit_load_typed_array_length(node_id),
            Op::CheckTypedArrayStorage => {
                let exit = self.exit_site(node_id);
                self.masm.branch64_imm(
                    Condition::Equal,
                    self.input(node_id, 0),
                    self.runtime.layout.typed_array_cached_data_offset_invalid as i64,
                    exit,
                );
            }
            Op::LoadTypedArrayDataOffset => {
                self.masm.load64(
                    self.output(node_id),
                    &Address::new(
                        self.input(node_id, 0),
                        self.runtime.layout.typed_array_cached_data_offset as i32,
                    ),
                );
            }
            // `cage_base + (offset & mask)`
            Op::TypedArrayDataAddress => {
                let output = self.output(node_id);
                let mask = self.runtime.layout.primitive_storage_cage_offset_mask;
                let base = self.runtime.primitive_storage_cage_base;
                match self.input_value(node_id, 0) {
                    InputValue::Register(offset) => {
                        self.masm.and64_imm(output, offset, mask);
                        self.masm.add64_imm(output, output, base as i64);
                    }
                    InputValue::Constant(offset) => {
                        self.masm.move_imm64(output, base.wrapping_add(offset & mask));
                    }
                }
            }
            Op::CheckBounds => self.emit_check_bounds(node_id, Condition::AboveOrEqual, Condition::BelowOrEqual),
            Op::CheckLoopLimit | Op::CheckSliceLimit => {
                self.emit_check_bounds(node_id, Condition::Above, Condition::Below);
            }
            Op::CheckBothBounds => self.emit_check_both_bounds(node_id),
            Op::CheckTypedArrayBounds => self.emit_check_typed_array_bounds(node_id),
            Op::LoadElementAt { kind } => self.emit_load_element_at(node_id, *kind),
            Op::StoreElementAt { kind } => self.emit_store_element_at(node_id, *kind),
            Op::LoadDataViewValue { element } => self.emit_load_data_view_value(node_id, *element),
            Op::LoadAtomicTypedArrayLength => self.emit_load_atomic_typed_array_length(node_id),
            Op::LoadAtomicTypedArrayDataOffset => self.emit_load_atomic_typed_array_data_offset(node_id),
            Op::LoadTypedArrayKind => {
                let address = Address::new(self.input(node_id, 0), self.runtime.layout.typed_array_kind as i32);
                self.masm.load8(self.output(node_id), &address);
            }
            Op::AtomicsAccess { op, element } => self.emit_atomics_access(node_id, *op, *element),
            Op::SpinLoopHint => self.masm.spin_loop_hint(),
            Op::StoreDataViewValue { element } => self.emit_store_data_view_value(node_id, *element),
            Op::CheckNotHole => self.emit_check_not_hole(node_id),
            Op::SameValue => self.emit_same_value(node_id),
            Op::StrictlyEquals { equal } => self.emit_comparison_call(node_id, self.runtime.strictly_equals, !equal),
            Op::StringOrder => self.emit_comparison_call(node_id, self.runtime.string_order, false),
            Op::TaggedEquals { equal } => {
                let (lhs, output) = (self.input(node_id, 0), self.output(node_id));
                let condition = if *equal { Condition::Equal } else { Condition::NotEqual };
                match self.input_value(node_id, 1) {
                    InputValue::Register(rhs) => self.masm.compare64_set(condition, output, lhs, rhs),
                    InputValue::Constant(bits) if self.cell_encoding.is_cell_value(bits) => {
                        let scratch = self.pinned.scratch;
                        self.masm.move_cell(scratch, CellConstant::value(bits));
                        self.masm.compare64_set(condition, output, lhs, scratch);
                    }
                    InputValue::Constant(bits) => self.masm.compare64_imm_set(condition, output, lhs, bits as i64),
                }
            }
            Op::TryAwait | Op::PrimitiveToString | Op::CallIntrinsic { .. } | Op::ToObject | Op::ArrayCreate => {
                let function = match node.op {
                    Op::TryAwait => self.runtime.try_await,
                    Op::PrimitiveToString => self.runtime.primitive_to_string,
                    Op::CallIntrinsic { intrinsic } => (self.runtime.helper_calls.0)(intrinsic),
                    Op::ToObject => self.runtime.to_object,
                    _ => self.runtime.array_create,
                };
                if function == 0 {
                    return Err(CompileFailure::MissingRuntimeHelper { opcode: None });
                }
                let intrinsic = match node.op {
                    Op::CallIntrinsic { intrinsic } => Some(intrinsic),
                    _ => None,
                };
                let layout = self.runtime.layout;
                match intrinsic {
                    Some(
                        method @ (Intrinsic::StringPrototypeSlice
                        | Intrinsic::StringPrototypeSubstring
                        | Intrinsic::StringPrototypeSubstr),
                    ) if self.can_allocate_substring(node_id) => {
                        self.emit_substring(method, function)?;
                    }
                    Some(Intrinsic::StringFromWideCodeUnit) if layout.fly_string_cache != 0 => {
                        self.emit_wide_character_string(node_id, function);
                    }
                    Some(Intrinsic::StringIteratorStep)
                        if layout.string_iterator_class != 0 && layout.single_latin1_character_strings != 0 =>
                    {
                        self.emit_string_iterator_step(node_id, function);
                    }
                    Some(method @ (Intrinsic::StringPrototypeToLowerCase | Intrinsic::StringPrototypeToUpperCase))
                        if layout.fly_string_cache != 0 && self.runtime.short_string_cache_miss != 0 =>
                    {
                        self.emit_short_ascii_case(node_id, method == Intrinsic::StringPrototypeToUpperCase, function);
                    }
                    _ => {
                        // NB: The values of a last `HelperOperand::Values` go on the native stack, and their address and count
                        //     in the argument registers after those of the inputs before them.
                        let values = intrinsic
                            .and_then(|method| method.helper_call())
                            .and_then(|call| call.values_input());
                        let bytes = values.map_or(0, |first| self.push_input_values(node_id, first, first + 1));
                        self.masm.move64(M::ARGUMENT_GPRS[0], self.pinned.vm);
                        self.masm.call_absolute(function);
                        if bytes != 0 {
                            self.masm.add64_imm(M::STACK_POINTER, M::STACK_POINTER, bytes);
                        }
                    }
                }
            }
            Op::Generic {
                opcode,
                executable,
                pc,
                call,
            } => {
                self.emit_generic(*opcode, *executable, *pc, *call)?;
            }
            Op::CallNativeAccessor {
                executable,
                pc,
                part,
                target,
                ..
            } => {
                self.emit_call_native_accessor(node_id, *executable, *pc, *part, *target)?;
            }
            Op::CallDirect { executable, pc, .. } | Op::CallNative { executable, pc, .. } => {
                let (executable, pc) = (*executable, *pc);
                // NB: A call in an inlined callee that does not run without
                //     the frames of its inlined calls runs in them.
                let (registers, published) = if self.publishes_frames(node_id) {
                    self.emit_publish_frames_or_save_inputs(node_id)?
                } else {
                    (InputRegisters::Saved(RegisterList::new()), Default::default())
                };
                if matches!(self.graph.node(node_id).op, Op::CallDirect { .. }) {
                    self.emit_call_direct(node_id, executable, pc, &registers)?;
                } else {
                    self.emit_call_native(node_id, executable, pc, &registers)?;
                }
                self.emit_pop_published_frames(published);
            }
            Op::CallForwardingArguments { executable, pc } => {
                self.emit_forwarded_arguments_call(*executable, *pc)?;
            }
            Op::AllocateObject { shape, reserve, .. } => {
                self.emit_allocate_object(node_id, *shape, *reserve)?;
            }
            Op::InitializeNamed { offset } => self.emit_initialize_named(node_id, *offset)?,
            Op::AllocateArray { count, shared } => self.emit_allocate_array(node_id, *count, *shared)?,
            Op::AllocateFunction {
                executable,
                shared_function_data_index,
                ..
            } => self.emit_allocate_function(node_id, *executable, *shared_function_data_index)?,
            Op::AllocateEnvironment { layout } | Op::AllocateFunctionEnvironment { layout } => {
                self.emit_allocate_environment(node_id, *layout)?;
            }
            Op::InitializeElement { index } => self.emit_initialize_element(node_id, *index)?,
            Op::LoadFrameField { field } => self.emit_load_frame_field(node_id, *field),
            Op::SliceArguments => {
                let exit = self.exit_site(node_id);
                let start = self.input(node_id, 0);
                debug_assert_eq!(start, M::ARGUMENT_GPRS[2]);
                let scratch = self.pinned.scratch;
                self.branch_on_tag(Condition::NotEqual, start, value::INT32_TAG, scratch, exit);
                self.masm.move64(M::ARGUMENT_GPRS[0], self.pinned.vm);
                self.masm.move64(M::ARGUMENT_GPRS[1], self.pinned.frame);
                self.masm.call_absolute(self.runtime.slice_arguments);
            }
            Op::ArgumentCount => {
                let output = self.output(node_id);
                let count = self.frame_field(self.runtime.offsets.execution_context_passed_argument_count);
                self.masm.load32(output, &count);
            }
            Op::LoadArgument { arguments_base } => self.emit_load_argument(node_id, *arguments_base)?,
            Op::Jump { target } => self.jump_to(*target),
            Op::Branch {
                condition,
                if_true,
                if_false,
            } => self.emit_branch(node_id, *condition, *if_true, *if_false),
            Op::BranchOnPc { pc, if_true, if_false } => {
                let input = self.input(node_id, 0);
                let label = self.label(*if_true);
                self.masm.branch32_imm(Condition::Equal, input, *pc as i32, label);
                self.jump_to(*if_false);
            }
            Op::Int32Switch { cases, targets } => self.emit_int32_switch(node_id, cases, targets),
            Op::Return => {
                debug_assert_eq!(self.input(node_id, 0), M::RETURN_GPRS[0]);
                self.emit_return(JitStatus::Returned);
            }
            Op::Exit { kind } => {
                let index = u32::try_from(self.sites.len()).expect("site count fits in u32");
                self.sites.push((node_id, SiteKind::Exit(*kind)));
                self.annotate(CodeAnnotation::Exit { index, node: node_id });
                let exit_stub = self.exit_stub;
                self.masm.jump_passing_index(index, exit_stub);
            }
            Op::Unreachable => self.masm.unreachable(),
            Op::CheckValue { expected, .. } => {
                let exit = self.exit_site(node_id);
                self.branch64_value(Condition::NotEqual, self.input(node_id, 0), *expected, exit);
            }
            Op::CheckInitialized => {
                let exit = self.exit_site(node_id);
                self.masm
                    .branch64_imm(Condition::Equal, self.input(node_id, 0), value::EMPTY as i64, exit);
            }
            Op::Typeof => self.emit_typeof(node_id),
            Op::TypeofIs { kind, equal } => self.emit_typeof_is(node_id, *kind, *equal),
            Op::EmptyToUndefined => {
                let output = self.output(node_id);
                let done = self.masm.new_label();
                self.masm.move64(output, self.input(node_id, 0));
                self.masm
                    .branch64_imm(Condition::NotEqual, output, value::EMPTY as i64, done);
                self.masm.move_imm64(output, value::UNDEFINED);
                self.masm.bind(done);
            }
            Op::CheckString | Op::CheckObject => {
                let exit = self.exit_site(node_id);
                let tag = if matches!(self.graph.node(node_id).op, Op::CheckString) {
                    value::STRING_TAG
                } else {
                    value::OBJECT_TAG
                };
                self.branch_on_tag(
                    Condition::NotEqual,
                    self.input(node_id, 0),
                    tag,
                    self.pinned.scratch,
                    exit,
                );
            }
            Op::CheckObjectOrNull => {
                let exit = self.exit_site(node_id);
                let scratch = self.pinned.scratch;
                let object = self.masm.new_label();
                self.extract_and_branch_on_tag(
                    Condition::Equal,
                    self.input(node_id, 0),
                    value::OBJECT_TAG,
                    scratch,
                    object,
                );
                self.branch_on_extracted_tag(Condition::NotEqual, scratch, value::NULL_TAG, exit);
                self.masm.bind(object);
            }
            Op::CheckShape { shapes } => self.emit_check_shape(node_id, shapes),
            Op::LoadDefaultPropertyCount => {
                let exit = self.exit_site(node_id);
                let layout = self.runtime.layout;
                let output = self.output(node_id);
                let shape = Address::new(self.input(node_id, 0), self.runtime.offsets.object_shape as i32);
                self.emit_load_compressed_cell(output, &shape);
                self.masm.branch_test8_memory(
                    Condition::NonZero,
                    &Address::new(output, layout.shape_flags as i32),
                    layout.shape_flag_needs_property_filter,
                    exit,
                );
                self.masm
                    .load32(output, &Address::new(output, layout.shape_property_count as i32));
            }
            Op::CheckPrototypeChainValid { validity } => {
                let exit = self.exit_site(node_id);
                let scratch = self.pinned.scratch;
                self.move_cell(scratch, *validity);
                self.branch_unless_prototype_chain_valid(scratch, exit);
            }
            Op::AssumeValid => {
                // NB: Costs nothing while the code is valid: the runtime
                //     replaces the no-ops with a jump to the exit when it
                //     invalidates the code.
                let exit = self.exit_site(node_id);
                let offset = self.masm.patchable_nop();
                self.invalidation_points.push((offset, exit));
            }
            Op::CheckInterrupt => {
                // NB: This fuses into one micro-op on x86-64, unlike a comparison of a word in memory with zero.
                let exit = self.exit_site(node_id);
                let limit = Address::new(self.pinned.vm, self.runtime.offsets.vm_jit_native_stack_limit as i32);
                self.masm.branch_if_stack_pointer_below(&limit, exit);
            }
            Op::GetPrototypeOf { executable } => self.emit_get_prototype_of(node_id, *executable),
            Op::HasInPrototypeChain => self.emit_has_in_prototype_chain(node_id),
            Op::LoadGlobalBinding { environment, index } => {
                let exit = self.exit_site(node_id);
                let output = self.output(node_id);
                let slot = self.global_binding_slot(output, *environment, *index)?;
                self.masm.load64(output, &slot);
                self.masm
                    .branch64_imm(Condition::Equal, output, value::EMPTY as i64, exit);
            }
            Op::StoreGlobalBinding { environment, index } => {
                let exit = self.exit_site(node_id);
                let values = self.temp(node_id, 0);
                let slot = self.global_binding_slot(values, *environment, *index)?;
                self.masm
                    .branch64_memory_imm(Condition::Equal, &slot, value::EMPTY as i64, exit);
                self.store_input_in_cell(&slot, node_id, 0);
            }
            Op::LoadAccessorFunction { offset, part } => {
                let exit = self.exit_site(node_id);
                let output = self.output(node_id);
                let field = self.emit_load_accessor(node_id, output, *offset, *part, exit)?;
                self.emit_load_compressed_cell_or_branch(output, &field, exit);
                self.box_object(output);
            }
            Op::LoadDirectGetter { descriptor, .. } => self.emit_specialized_getter(node_id, descriptor),
            Op::CheckAccessorFunction { offset, part, function } => {
                let exit = self.exit_site(node_id);
                let accessor = self.temp(node_id, 0);
                let field = self.emit_load_accessor(node_id, accessor, *offset, *part, exit)?;
                self.masm
                    .branch32_memory_cell(Condition::NotEqual, &field, function.compressed(), exit);
            }
            Op::LoadNamed { offset, holds_data } => {
                let exit = (!holds_data).then(|| self.exit_site(node_id));
                let output = self.output(node_id);
                let slot = self.named_property_address(output, *offset)?;
                let cell = self.cell_address_of(node_id, output, 1);
                let storage = Address::new(cell, self.runtime.offsets.object_named_properties as i32);
                self.masm.load64(output, &storage);
                if let Some(exit) = exit {
                    self.emit_exit_if_accessor(&slot, exit);
                }
                self.masm.load64(output, &slot);
            }
            Op::StoreNamed { offset, holds_data } => {
                let exit = (!holds_data).then(|| self.exit_site(node_id));
                let storage = self.temp(node_id, 0);
                let slot = self.named_property_address(storage, *offset)?;
                let cell = self.cell_address_of(node_id, storage, 2);
                let storage_field = Address::new(cell, self.runtime.offsets.object_named_properties as i32);
                self.masm.load64(storage, &storage_field);
                if let Some(exit) = exit {
                    self.emit_exit_if_accessor(&slot, exit);
                }
                self.store_input_in_cell(&slot, node_id, 1);
            }
            Op::AddNamed { offset, shape, .. } => self.emit_add_named(node_id, *offset, *shape)?,
            Op::ShapeSwitch { shapes, targets } => {
                let exit = self.exit_site(node_id);
                self.emit_load_compressed_shape_of(node_id, self.pinned.scratch, 1);
                for (shape, block) in shapes.iter().zip(*targets) {
                    let label = self.label(*block);
                    self.emit_branch_on_shape(*shape, label, exit);
                }
                self.masm.jump(exit);
            }
            Op::ProbePropertyCache {
                executable,
                cache,
                property,
                native_getters,
            } => {
                self.emit_probe_property_cache(node_id, *executable, *cache, *property, native_getters)?;
            }
            Op::ProbeKeyedCache {
                executable,
                cache,
                native_getters,
            } => self.emit_probe_keyed_cache(node_id, *executable, *cache, native_getters)?,
            Op::ProbeDirectIndexedGetter { reads_past_end } => {
                self.emit_direct_indexed_getter(node_id, *reads_past_end);
            }
            Op::ProbeKeyedStore { executable, cache } => self.emit_probe_keyed_store(node_id, *executable, *cache)?,
            Op::ProbeFieldDefinition { executable, cache } => {
                self.emit_probe_field_definition(node_id, *executable, *cache)?;
            }
            Op::ProbeGlobalCache { cache } => self.emit_probe_global_cache(node_id, *cache)?,
            Op::ProbeHasProperty { test, short_name } => self.emit_probe_has_property(node_id, *test, *short_name),
            Op::ProbeGlobalStore { cache } => self.emit_probe_global_store(node_id, *cache)?,
            Op::ProbePropertyStore {
                executable,
                cache,
                property,
            } => {
                self.emit_probe_property_store(node_id, *executable, *cache, *property)?;
            }
            Op::CallSlowPath {
                opcode,
                executable,
                saves_registers: true,
                ..
            } => self.emit_call_slow_path(slow_path_calls::SlowPath {
                node: node_id,
                opcode: *opcode,
                executable: *executable,
            })?,
            Op::UnboxInt32 => {
                let (output, input) = (self.output(node_id), self.input(node_id, 0));
                self.masm.move32(output, input);
            }
            Op::UnboxDouble => self.emit_unbox_double(node_id),
            Op::Int32Abs => {
                let (output, input) = (self.output(node_id), self.input(node_id, 0));
                let positive = self.masm.new_label();
                self.masm.move32(output, input);
                self.masm
                    .branch32_imm(Condition::GreaterThanOrEqual, output, 0, positive);
                self.masm.neg32(output, output);
                self.masm.bind(positive);
            }
            Op::Int32CountLeadingZeros => {
                let (output, input) = (self.output(node_id), self.input(node_id, 0));
                self.masm.count_leading_zeros32(output, input);
            }
            Op::Int32ToFloat64 => {
                let (output, input) = (self.float_output(node_id), self.input(node_id, 0));
                self.masm.convert_int32_to_double(output, input);
            }
            // NB: Booleans are 0 or 1 in the low 32 bits already.
            Op::BoolToInt32 => {
                let (output, input) = (self.output(node_id), self.input(node_id, 0));
                self.masm.move32(output, input);
            }
            Op::BoxFloat64 => self.emit_box_float64(node_id),
            Op::Float64Unary { op } => self.emit_float64_unary(node_id, *op),
            Op::CallFloat64Function { function } => self.emit_call_float64_function(node_id, *function)?,
            Op::Float64Binary { op } => self.emit_float64_binary(node_id, *op),
            Op::Float64Min | Op::Float64Max => {
                let (lhs, rhs, output) = (
                    self.float_input(node_id, 0),
                    self.float_input(node_id, 1),
                    self.float_output(node_id),
                );
                if matches!(node.op, Op::Float64Min) {
                    self.masm.min_double(output, lhs, rhs);
                } else {
                    self.masm.max_double(output, lhs, rhs);
                }
            }
            Op::Int32Min | Op::Int32Max | Op::Uint32Min => {
                let (lhs, rhs, output) = (self.input(node_id, 0), self.input(node_id, 1), self.output(node_id));
                let condition = match node.op {
                    Op::Int32Min => Condition::LessThan,
                    Op::Int32Max => Condition::GreaterThan,
                    _ => Condition::Below,
                };
                self.masm.select32(condition, lhs, rhs, output, lhs, rhs);
            }
            Op::Float64Compare { comparison } => self.emit_float64_compare(node_id, *comparison),
            Op::Float64ToInt32 => self.emit_float64_to_int32(node_id),
            Op::Float64ToUint8Clamped => self.emit_float64_to_uint8_clamped(node_id),
            Op::Uint32ToFloat64 => self.emit_uint32_to_float64(node_id),
            Op::StringsEqual { equal } => self.emit_strings_equal(node_id, *equal, false, false),
            Op::StringEqualsValue {
                equal, short_string, ..
            } if *short_string != 0 => self.emit_short_string_equals_value(node_id, *equal, *short_string),
            Op::StringEqualsValue { equal, interned, .. } => self.emit_strings_equal(node_id, *equal, true, *interned),
            Op::ConcatenateStrings { key } => self.emit_concatenate_strings(node_id, *key)?,
            Op::IntegerToString => self.emit_integer_to_string(node_id),
            Op::StringAddress => {
                let (output, input) = (self.output(node_id), self.input(node_id, 0));
                self.emit_unbox_cell(output, input);
            }
            Op::StringLength => self.emit_string_length(node_id),
            Op::LoadStringCodeUnit | Op::LoadStringCodePoint => self.emit_string_read_node(node_id),
            Op::SingleCharacterString => self.emit_single_character_string(node_id),
            Op::CheckAppendableArray => self.emit_check_appendable_array(node_id),
            Op::LoadElementsLength => {
                let (output, object) = (self.output(node_id), self.input(node_id, 0));
                let size = self.runtime.layout.object_indexed_array_like_size as i32;
                self.masm.load32(output, &Address::new(object, size));
            }
            Op::LoadElementsCapacity => self.emit_load_elements_capacity(node_id),
            Op::LoadElementOrEmpty => self.emit_load_element_or_empty(node_id),
            Op::LoadElementChecked => self.emit_load_element_checked(node_id),
            Op::AppendElement => self.emit_append_element_node(node_id),
            Op::PopElement => self.emit_pop_element_node(node_id),
            Op::CallArrayPush => self.emit_call_array_push(node_id),
            Op::CallArraySplice { returns_removed } => self.emit_call_array_splice(node_id, *returns_removed),
            Op::CallStoreIndexedElement => self.emit_call_store_indexed_element(node_id),
            Op::OpenArrayIteration => self.emit_open_iteration(node_id, self.runtime.open_array_iteration),
            Op::OpenPropertyIteration => self.emit_open_property_iteration(node_id),
            Op::LoadArrayIteratorArray => self.emit_load_array_iterator_array(node_id),
            Op::LoadArrayIteratorIndex => self.emit_load_array_iterator_index(node_id),
            Op::StoreArrayIteratorIndex => self.emit_store_array_iterator_index(node_id),
            Op::FinishArrayIterator => self.emit_finish_array_iterator(node_id),
            Op::SlowPathOutput { index } => self.emit_slow_path_output(node_id, *index)?,
            Op::LoadPropertyIteratorKeyCount => self.emit_load_property_iterator_key_count(node_id),
            Op::LoadPropertyIteratorKey => self.emit_load_property_iterator_key(node_id),
            Op::CallSlowPath {
                opcode,
                executable,
                pc,
                saves_registers: false,
                ..
            } => self.emit_slow_path_call_on_values(node_id, *opcode, *executable, *pc)?,
        }

        if node.repr == Some(Repr::Int32)
            && let Some(Location::Register(register)) = allocation.output
        {
            self.extend_int32_output(node_id, Gpr(register));
        }
        if let (Some(Location::Register(register)), Some(slot)) = (allocation.output, allocation.spill_slot) {
            self.emit_move(&Move {
                from: Location::Register(register),
                to: Location::Stack(slot),
            });
        }
        Ok(())
    }

    /// Makes the high 32 bits of `output`, the `Repr::Int32` output of `node`, zero, as those of every value of this
    /// representation are, unless its lowering does that (see `lowering_info::zero_extends_int32_output()`).
    fn extend_int32_output(&mut self, node: NodeId, output: Gpr) {
        if !lowering_info::zero_extends_int32_output(&self.graph.node(node).op) {
            self.masm.move32(output, output);
        } else if self.verify {
            let (scratch, extended) = (self.pinned.scratch, self.masm.new_label());
            self.masm.shr64_imm(scratch, output, 32);
            self.masm.branch_test64(Condition::Zero, scratch, u64::MAX, extended);
            self.masm.unreachable();
            self.masm.bind(extended);
        }
    }

    /// Makes `leave_arguments` the slots of the compiled function's frame,
    /// as the frame state of `node` describes it, that hold the arguments
    /// object the code never created, and whether it is a mapped one.
    fn find_virtual_arguments_slots(&mut self, node: NodeId) {
        self.leave_arguments.clear();
        let Some(frame_state) = self.graph.node(node).frame_state else {
            return;
        };
        // NB: Only the compiled function's own frame, the outermost
        //     one, keeps an arguments object virtual.
        let root = self
            .graph
            .frame_state_chain(frame_state)
            .last()
            .expect("the chain is not empty");
        let graph = self.graph;
        self.leave_arguments
            .extend(graph.frame_state(root).values.iter().filter_map(|(slot, value)| {
                let bits = graph.constant_value(*value)?;
                value::virtual_arguments_kind(bits).map(|mapped| (*slot, mapped))
            }));
    }

    /// What the comparison being emitted does with its result, and the
    /// labels it goes to where it is true and where it is false.
    fn comparison_use(&mut self) -> (ComparisonUse, Label, Label) {
        if let Some((if_true, if_false)) = self.fused_comparison.take() {
            let branch = ComparisonUse::Branch { if_true, if_false };
            return (branch, self.label(if_true), self.label(if_false));
        }
        let done = self.masm.new_label();
        let (if_true, if_false) = (self.masm.new_label(), self.masm.new_label());
        (ComparisonUse::Value { done }, if_true, if_false)
    }

    /// Once every path has branched to one of the comparison's labels,
    /// only a comparison used as a value needs code there.
    fn emit_comparison_result(&mut self, usage: ComparisonUse, output: Gpr, if_true: Label, if_false: Label) {
        if let ComparisonUse::Value { done } = usage {
            self.masm.bind(if_true);
            self.masm.move_imm32(output, 1);
            self.masm.jump(done);
            self.masm.bind(if_false);
            self.masm.move_imm32(output, 0);
            self.masm.bind(done);
        }
    }

    /// Replaces the address of an object with its prototype's address, continuing at `null` if there is
    /// none and at `exotic` if the method can run code.
    fn emit_load_ordinary_prototype(&mut self, object: Gpr, exotic: Label, null: Label) {
        let scratch = self.pinned.scratch;
        let layout = self.runtime.layout;
        let offsets = self.runtime.offsets;
        if layout.class_object_methods == 0 {
            self.masm.jump(exotic);
            return;
        }
        // Only objects with the ordinary [[GetPrototypeOf]] have the
        // prototype of their shape.
        self.emit_load_class(scratch, object);
        self.masm
            .load64(scratch, &Address::new(scratch, layout.class_object_methods as i32));
        self.masm.branch64_memory_imm(
            Condition::NotEqual,
            &Address::new(scratch, layout.object_methods_get_prototype_of as i32),
            0,
            exotic,
        );
        self.emit_load_compressed_cell(object, &Address::new(object, offsets.object_shape as i32));
        self.emit_load_compressed_cell_or_branch(object, &Address::new(object, layout.shape_prototype as i32), null);
    }

    fn emit_get_prototype_of(&mut self, node: NodeId, executable: Option<u32>) {
        let output = self.output(node);
        let primitive = self.masm.new_label();
        let declined = self.masm.new_label();
        let null = self.masm.new_label();
        let found = self.masm.new_label();
        let done = self.masm.new_label();
        let wrappers = executable.filter(|_| self.graph.known_input_tag(node, 0) != Some(value::OBJECT_TAG));
        if wrappers.is_some() {
            let input = self.input(node, 0);
            let scratch = self.pinned.scratch;
            self.extract_tag(scratch, input);
            self.branch_on_extracted_tag(Condition::NotEqual, scratch, value::OBJECT_TAG, primitive);
            self.emit_unbox_cell(output, input);
        } else {
            self.unbox_object_input_or_branch(output, node, 0, declined);
        }
        self.emit_load_ordinary_prototype(output, declined, null);
        self.masm.bind(found);
        self.box_object(output);
        self.masm.jump(done);
        self.masm.bind(null);
        self.masm.move_imm64(output, value::NULL);
        self.masm.jump(done);
        self.masm.bind(primitive);
        if let Some(executable) = wrappers {
            let snapshot = &self.snapshot.executables[executable as usize];
            let prototypes = [
                (value::INT32_TAG, snapshot.number_prototype),
                (value::STRING_TAG, snapshot.string_prototype),
                (value::BOOLEAN_TAG, snapshot.boolean_prototype),
                (value::SYMBOL_TAG, snapshot.symbol_prototype),
                (value::BIGINT_TAG, snapshot.bigint_prototype),
            ];
            self.emit_primitive_prototype(output, prototypes, found, declined);
        }
        self.masm.bind(declined);
        self.masm.move_imm64(output, value::EMPTY);
        self.masm.bind(done);
    }

    fn emit_has_in_prototype_chain(&mut self, node: NodeId) {
        let exit = self.exit_site(node);
        let (value, prototype) = (self.input(node, 0), self.input(node, 1));
        let output = self.output(node);
        let object = self.temp(node, 0);
        let scratch = self.pinned.scratch;
        let walk = self.masm.new_label();
        let (comparison_use, found, not_found) = self.comparison_use();
        // OrdinaryHasInstance throws unless the prototype is an object, and
        // values that are not objects have no prototype chain.
        self.branch_on_tag(Condition::NotEqual, prototype, value::OBJECT_TAG, scratch, exit);
        self.branch_on_tag(Condition::NotEqual, value, value::OBJECT_TAG, scratch, not_found);
        self.emit_unbox_cell(object, value);
        self.masm.bind(walk);
        self.emit_load_ordinary_prototype(object, exit, not_found);
        self.emit_unbox_cell(output, prototype);
        self.masm.branch64(Condition::Equal, object, output, found);
        self.masm.jump(walk);
        self.emit_comparison_result(comparison_use, output, found, not_found);
    }

    /// Whether objects the code meets may have the `[[IsHTMLDDA]]` internal
    /// slot, unless the code depends on no such object existing (see
    /// `GraphBuilder::assume_no_htmldda_objects()`).
    pub(super) fn htmldda_objects_may_exist(&self) -> bool {
        !self
            .graph
            .dependencies
            .contains(&crate::code::Dependency::NoHtmlDdaObjects)
    }

    /// The address of binding `index` of the global declarative environment
    /// `environment`, whose binding values `values` gets.
    fn global_binding_slot(&mut self, values: Gpr, environment: CellId, index: u32) -> Result<Address, CompileFailure> {
        self.move_cell(values, environment);
        let field = Address::new(
            values,
            self.runtime.layout.declarative_environment_binding_values as i32,
        );
        self.masm.load64(values, &field);
        Ok(Address::new(values, checked_i32(8 * u64::from(index))?))
    }

    /// The address of named property `offset` in the storage at `storage`.
    fn named_property_address(&self, storage: Gpr, offset: u32) -> Result<Address, CompileFailure> {
        Ok(Address::new(storage, checked_i32(8 * u64::from(offset))?))
    }

    /// The register holding the address of the object in input 0 of
    /// `node`: its `CellAddress` input at `address_input`, if it has one, or
    /// `temp`, which gets the decoded address.
    fn cell_address_of(&mut self, node: NodeId, temp: Gpr, address_input: usize) -> Gpr {
        if self.graph.node(node).inputs.len() > address_input {
            return self.input(node, address_input);
        }
        self.emit_unbox_cell(temp, self.input(node, 0));
        temp
    }

    /// `dst` = the compressed shape of the object in input 0 of `node`,
    /// whose `CellAddress` may be input `address_input`.
    fn emit_load_compressed_shape_of(&mut self, node: NodeId, dst: Gpr, address_input: usize) {
        let shape = self.shape_field_of(node, dst, address_input);
        self.masm.load32(dst, &shape);
    }

    /// The address of the shape field of the object in input 0 of `node`,
    /// whose `CellAddress` may be input `address_input`, or else is decoded
    /// into `temp`.
    fn shape_field_of(&mut self, node: NodeId, temp: Gpr, address_input: usize) -> Address {
        let cell = self.cell_address_of(node, temp, address_input);
        Address::new(cell, self.runtime.offsets.object_shape as i32)
    }
    /// `StoreSlot`: writes input 0, boxed if it is unboxed, to frame slot
    /// `slot`.
    fn emit_store_slot(&mut self, node_id: NodeId, slot: u32) -> Result<(), CompileFailure> {
        let address = self.slot_address(slot)?;
        let Location::Register(value) = self.allocation.inputs(node_id)[0] else {
            unreachable!("inputs are in registers");
        };
        match self.graph.node(self.graph.node(node_id).inputs[0]).repr {
            Some(repr) if repr != crate::code::Repr::Tagged => {
                let scratch = self.pinned.scratch;
                self.emit_box_register(scratch, value, repr);
                self.masm.store64(&address, scratch);
            }
            _ => self.masm.store64(&address, Gpr(value)),
        }
        Ok(())
    }

    /// `LoadFrameField`: a field of the running execution context.
    fn emit_load_frame_field(&mut self, node_id: NodeId, field: FrameField) {
        let offsets = self.runtime.offsets;
        let output = self.output(node_id);
        let offset = match field {
            FrameField::LexicalEnvironment => offsets.execution_context_lexical_environment,
            FrameField::PrivateEnvironment => offsets.execution_context_private_environment,
            FrameField::Function => offsets.execution_context_function,
            // NB: The running frame runs in the current realm.
            FrameField::Realm => {
                self.masm
                    .load64(output, &Address::new(self.pinned.vm, offsets.vm_current_realm as i32));
                return;
            }
            FrameField::Executable => offsets.execution_context_executable,
        };
        self.masm.load64(output, &self.frame_field(offset));
    }

    /// `LoadArgument`: the passed argument at the `Repr::Int32` index input 0,
    /// exiting for indices past the passed argument count.
    fn emit_load_argument(&mut self, node_id: NodeId, arguments_base: u32) -> Result<(), CompileFailure> {
        let exit = self.exit_site(node_id);
        let (index, output, scratch) = (self.input(node_id, 0), self.output(node_id), self.pinned.scratch);
        let count = self.frame_field(self.runtime.offsets.execution_context_passed_argument_count);
        self.masm.load32(scratch, &count);
        self.masm.move32(output, index);
        // Negative indices are above every count.
        self.masm.branch32(Condition::AboveOrEqual, output, scratch, exit);
        let first =
            checked_i32(u64::from(self.runtime.offsets.execution_context_slots) + 8 * u64::from(arguments_base))?;
        let address = Address::indexed(self.pinned.frame, output, crate::asm::Scale::Eight, first);
        self.masm.load64(output, &address);
        Ok(())
    }

    /// `CheckShape`: exits unless the object has one of `shapes`.
    fn emit_check_shape(&mut self, node_id: NodeId, shapes: &[ShapeCheck]) {
        let exit = self.exit_site(node_id);
        // OPTIMIZATION: An object has a shape exactly when its compressed
        //               shape is the shape's compressed pointer, so shapes
        //               are compared without decoding, against 32-bit
        //               immediates.
        match shapes {
            [shape] if shape.dictionary_generation.is_none() => {
                let field = self.shape_field_of(node_id, self.pinned.scratch, 1);
                self.masm
                    .branch32_memory_cell(Condition::NotEqual, &field, shape.shape.compressed(), exit);
            }
            _ => {
                self.emit_load_compressed_shape_of(node_id, self.pinned.scratch, 1);
                let Some((last, others)) = shapes.split_last() else {
                    self.masm.jump(exit);
                    return;
                };
                let matched = self.masm.new_label();
                for shape in others {
                    self.emit_branch_on_shape(*shape, matched, exit);
                }
                if last.dictionary_generation.is_none() {
                    self.masm
                        .branch32_cell(Condition::NotEqual, self.pinned.scratch, last.shape.compressed(), exit);
                } else {
                    self.emit_branch_on_shape(*last, matched, exit);
                    self.masm.jump(exit);
                }
                self.masm.bind(matched);
            }
        }
    }

    /// `AddNamed`: gives the object `shape` and stores input 1 into its new
    /// named property at `offset`.
    fn emit_add_named(&mut self, node_id: NodeId, offset: u32, shape: CellId) -> Result<(), CompileFailure> {
        // NB: Nothing can collect garbage between giving the object
        //     the shape with the property and storing its value.
        let storage = self.temp(node_id, 0);
        let cell = self.cell_address_of(node_id, storage, 2);
        let offsets = self.runtime.offsets;
        let shape_field = Address::new(cell, offsets.object_shape as i32);
        self.store_constant_compressed_cell_in_cell(&shape_field, shape.compressed());
        self.masm
            .load64(storage, &Address::new(cell, offsets.object_named_properties as i32));
        let slot = self.named_property_address(storage, offset)?;
        self.store_input_in_cell(&slot, node_id, 1);
        Ok(())
    }

    /// Branches to `matched` if the compressed shape in the scratch register
    /// is that of `shape`, or to `exit` if it is `shape` but its dictionary
    /// generation changed. Clobbers the scratch register only in the latter
    /// case.
    fn emit_branch_on_shape(&mut self, shape: ShapeCheck, matched: Label, exit: Label) {
        let scratch = self.pinned.scratch;
        let compressed = shape.shape.compressed();
        let Some(generation) = shape.dictionary_generation else {
            self.masm.branch32_cell(Condition::Equal, scratch, compressed, matched);
            return;
        };
        let other_shape = self.masm.new_label();
        self.masm
            .branch32_cell(Condition::NotEqual, scratch, compressed, other_shape);
        self.emit_decompress_cell(scratch);
        let generation_address = Address::new(scratch, self.runtime.offsets.shape_dictionary_generation as i32);
        self.masm.load32(scratch, &generation_address);
        self.masm
            .branch32_imm(Condition::Equal, scratch, generation as i32, matched);
        self.masm.jump(exit);
        self.masm.bind(other_shape);
    }

    /// Branches to `exit` if `value` is an accessor.
    fn emit_exit_if_accessor(&mut self, slot: &Address, exit: Label) {
        // NB: The tag is in the top 16 bits of the value in the slot.
        let tag = Address {
            displacement: slot.displacement + 6,
            ..*slot
        };
        self.masm
            .branch16_memory_imm(Condition::Equal, &tag, value::ACCESSOR_TAG, exit);
    }

    /// Loads the accessor in the named property at `offset` of the object
    /// that is input 1 of `node` into `dst`, exiting to `exit` where the
    /// property holds no accessor, and returns the address of its getter or
    /// setter.
    fn emit_load_accessor(
        &mut self,
        node: NodeId,
        dst: Gpr,
        offset: u32,
        part: crate::ir::AccessorPart,
        exit: Label,
    ) -> Result<Address, CompileFailure> {
        let cell = self.cell_address_of(node, dst, 1);
        let storage = Address::new(cell, self.runtime.offsets.object_named_properties as i32);
        self.masm.load64(dst, &storage);
        let slot = self.named_property_address(dst, offset)?;
        self.masm.load64(dst, &slot);
        self.branch_on_tag(Condition::NotEqual, dst, value::ACCESSOR_TAG, self.pinned.scratch, exit);
        self.emit_unbox_cell(dst, dst);
        let field = match part {
            crate::ir::AccessorPart::Getter => self.runtime.offsets.accessor_getter,
            crate::ir::AccessorPart::Setter => self.runtime.offsets.accessor_setter,
        };
        Ok(Address::new(dst, field as i32))
    }

    /// The heap region is aligned to its size, so the offset and base
    /// share no bits. On AArch64 the base can often be an ORR immediate
    /// even when it would have to be loaded into a register to add it.
    fn apply_heap_region_base(&mut self, dst: Gpr) {
        self.masm.or64_imm(dst, dst, self.runtime.heap_region_base);
    }

    /// `dst = heap_region_base + (value & offset_mask)`, the cell pointer of
    /// a cell value, which is in the heap region whatever the value is.
    fn emit_unbox_cell(&mut self, dst: Gpr, value: Gpr) {
        self.masm.replace_high_bits64(
            dst,
            value,
            self.runtime.heap_region_offset_mask,
            self.runtime.heap_region_base,
        );
    }

    /// Test for a class that has an allocator of its own. Shared blocks
    /// tag their class pointer and cannot match (see runtime_layout).
    fn branch_on_block_class(&mut self, cell: Gpr, class: u64, condition: Condition, target: Label) {
        let block = self.pinned.scratch;
        let layout = self.runtime.layout;
        self.masm.and64_imm(block, cell, layout.cell_block_mask);
        self.masm.branch64_memory_imm(
            condition,
            &Address::new(block, layout.block_class_offset as i32),
            class as i64,
            target,
        );
    }

    /// `dst = the class of the cell at cell`, which the cell's block holds,
    /// or the cell keeps after itself if its block is one of an allocator
    /// that classes share.
    fn emit_load_class(&mut self, dst: Gpr, cell: Gpr) {
        assert_ne!(dst, cell, "the cell is read after its block");
        let layout = self.runtime.layout;
        let done = self.masm.new_label();
        self.masm.and64_imm(dst, cell, layout.cell_block_mask);
        self.masm
            .load64(dst, &Address::new(dst, layout.block_class_offset as i32));
        self.masm
            .branch_test64(Condition::Zero, dst, layout.block_class_tail_tag, done);
        let cell_size = layout.class_cell_size as i32 - layout.block_class_tail_tag as i32;
        self.masm.load32(dst, &Address::new(dst, cell_size));
        self.masm.load64(dst, &Address::indexed(cell, dst, Scale::One, 0));
        self.masm.bind(done);
    }

    /// `dst = heap_region_base + (dst << 3)`, the cell pointer the
    /// compressed cell pointer in `dst` (zero-extended, not null) names,
    /// which is in the heap region whatever its 32 bits are.
    fn emit_decompress_cell(&mut self, dst: Gpr) {
        self.masm.shl64_imm(dst, dst, COMPRESSED_POINTER_SHIFT);
        self.apply_heap_region_base(dst);
    }

    /// Loads the compressed cell pointer field at `address`, which is not
    /// null, into `dst` as a cell pointer.
    fn emit_load_compressed_cell(&mut self, dst: Gpr, address: &Address) {
        self.masm.load32(dst, address);
        self.emit_decompress_cell(dst);
    }

    /// Loads the compressed cell pointer field at `address` into `dst` as a
    /// cell pointer, or 0 if it is null.
    fn emit_load_nullable_compressed_cell(&mut self, dst: Gpr, address: &Address) {
        let null = self.masm.new_label();
        self.masm.load32(dst, address);
        self.masm.branch_test32(Condition::Zero, dst, u32::MAX, null);
        self.emit_decompress_cell(dst);
        self.masm.bind(null);
    }

    /// Loads the private environment of the ECMAScript function that
    /// `function` holds into `dst`, another register, as a cell pointer, or 0
    /// if it has none.
    fn emit_load_function_private_environment(&mut self, dst: Gpr, function: Gpr) {
        let offsets = self.runtime.offsets;
        let done = self.masm.new_label();
        self.masm
            .load8(dst, &Address::new(function, offsets.object_class_bits as i32));
        self.masm
            .and32_imm(dst, dst, offsets.ecmascript_function_flag_has_rare_data);
        self.masm.branch_test32(Condition::Zero, dst, u32::MAX, done);
        self.emit_load_nullable_compressed_cell(
            dst,
            &Address::new(function, offsets.ecmascript_function_private_environment as i32),
        );
        self.masm.bind(done);
    }

    /// Loads the compressed cell pointer field at `address` into `dst` as a
    /// cell pointer, or branches to `null` if it is null.
    fn emit_load_compressed_cell_or_branch(&mut self, dst: Gpr, address: &Address, null: Label) {
        self.masm.load32(dst, address);
        self.masm.branch_test32(Condition::Zero, dst, u32::MAX, null);
        self.emit_decompress_cell(dst);
    }

    /// Stores the cell pointer `cell` (or 0 for null) to the compressed cell
    /// pointer field at `address`, through `temp`, which may be `cell`. The
    /// heap region is aligned to its size, so compressing needs no base.
    fn emit_store_compressed_cell(&mut self, address: &StoreAddress, cell: Gpr, temp: Gpr) {
        self.masm.shr64_imm(temp, cell, COMPRESSED_POINTER_SHIFT);
        self.masm.store32(address, temp);
    }

    /// The `Enter` bytecode: empty registers and locals, constants copied
    /// into the frame, and the frame marked initialized (and published).
    fn emit_initialize_frame(&mut self, node: NodeId) -> Result<(), CompileFailure> {
        let (value, cursor) = (self.temp(node, 0), self.temp(node, 1));
        self.emit_frame_initialization(value, cursor, Self::lowering_fpr(0))
    }

    /// `EnsureFrameInitialized`: initializes the frame unless it is.
    fn emit_ensure_frame_initialized(&mut self, node: NodeId) -> Result<(), CompileFailure> {
        let (value, cursor) = (self.temp(node, 0), self.temp(node, 1));
        let done = self.masm.new_label();
        self.branch_if_frame_initialized(done);
        self.emit_frame_initialization(value, cursor, Self::lowering_fpr(0))?;
        self.masm.bind(done);
        Ok(())
    }

    fn branch_if_frame_initialized(&mut self, target: Label) {
        let flag = self.frame_field(self.runtime.offsets.execution_context_frame_initialized);
        self.masm
            .branch_test8_memory(Condition::NonZero, &flag, u8::MAX, target);
    }

    /// `PublishFrame`: makes the frame the running execution context, which
    /// it may be already.
    fn emit_publish_frame(&mut self) {
        self.emit_publish_frame_from(self.pinned.frame);
    }

    /// Makes the frame in `frame` the running one.
    fn emit_publish_frame_from(&mut self, frame: Gpr) {
        let running = StoreAddress::outside_heap(Address::new(
            self.pinned.vm,
            self.runtime.offsets.vm_running_execution_context as i32,
        ));
        self.masm.store64(&running, frame);
    }

    /// Publishes the frame and initializes it like `Enter`, with `value` for
    /// the stored values, and with a loop using `cursor` for large frames.
    /// Stores two slots at a time through `vector`, which it clobbers (and
    /// which therefore holds no values: a lowering register, or any register
    /// in the out of line stub). Clobbers the scratch register.
    fn emit_frame_initialization(&mut self, value: Gpr, cursor: Gpr, vector: Fpr) -> Result<(), CompileFailure> {
        self.emit_publish_frame();
        // Up to this many registers and locals are emptied with one store per two slots, more in a loop.
        const UNROLLED_SLOTS: u32 = 64;
        let layout = self.snapshot.executables[0].layout;
        let slots = self.runtime.offsets.execution_context_slots;
        let first = crate::bytecode::RESERVED_REGISTER_COUNT;
        let mut fields = self.spare_fields.take();
        fields.clear();
        let unrolled = layout.registers_and_locals_count.saturating_sub(first) <= UNROLLED_SLOTS;
        if !unrolled {
            self.masm.move_imm64(value, value::EMPTY);
            let start = self.slot_address(first)?;
            let end = self.slot_address(layout.registers_and_locals_count)?;
            self.masm.load_effective_address(cursor, &start);
            self.masm.load_effective_address(self.pinned.scratch, &end);
            let again = self.masm.new_label();
            self.masm.bind(again);
            self.masm
                .store64(&StoreAddress::outside_heap(Address::new(cursor, 0)), value);
            self.masm.add64_imm(cursor, cursor, 8);
            self.masm.branch64(Condition::Below, cursor, self.pinned.scratch, again);
        } else {
            for index in first..layout.registers_and_locals_count {
                fields.push((slots + 8 * index, 8, Field::Value(value::EMPTY)));
            }
        }
        for (index, constant) in (0..).zip(&self.snapshot[self.snapshot.executables[0].constants]) {
            fields.push((
                slots + 8 * (layout.constants_base() + index),
                8,
                Field::Value(*constant),
            ));
        }
        fields.push((
            self.runtime.offsets.execution_context_frame_initialized,
            1,
            Field::Bits(1),
        ));
        self.emit_constant_fields_with_vector(NewMemory::Frame(self.pinned.frame), value, &mut fields, vector, &[])?;
        self.spare_fields = fields;
        Ok(())
    }

    /// Initializes the frame for slow paths, whose caller-saved general
    /// purpose registers are saved already, and which clobber the floating
    /// point registers. Uses two argument registers, the scratch register
    /// and the first floating point argument register, and does not call out
    /// or use the native frame's locals.
    fn emit_frame_initialization_stub(&mut self) -> Result<(), CompileFailure> {
        let Some(label) = self.frame_initialization_stub else {
            return Ok(());
        };
        self.annotate(CodeAnnotation::Tail("frame initialization (shared by slow paths)"));
        self.masm.bind(label);
        self.emit_frame_initialization(M::ARGUMENT_GPRS[0], M::ARGUMENT_GPRS[1], M::ARGUMENT_FPRS[0])?;
        self.masm.ret();
        Ok(())
    }

    /// Whether the input is a function object, as a boolean.
    fn emit_is_callable(&mut self, node: NodeId) {
        let value = self.input(node, 0);
        let output = self.output(node);
        let scratch = self.pinned.scratch;
        let not_callable = self.masm.new_label();
        let done = self.masm.new_label();
        self.branch_on_tag(Condition::NotEqual, value, value::OBJECT_TAG, scratch, not_callable);
        self.emit_unbox_cell(scratch, value);
        self.branch_on_object_flags(
            Condition::Zero,
            scratch,
            self.runtime.object_flag_is_function,
            not_callable,
        );
        self.masm.move_imm64(output, value::TRUE);
        self.masm.jump(done);
        self.masm.bind(not_callable);
        self.masm.move_imm64(output, value::FALSE);
        self.masm.bind(done);
    }

    /// Branches to `if_true` where `condition` holds, and to `if_false`
    /// otherwise. Where `if_true` comes next, the inverted condition branches
    /// to `if_false` instead, so that control falls through to `if_true`.
    fn emit_branch(&mut self, node: NodeId, condition: BranchCondition, if_true: BlockId, if_false: BlockId) {
        let true_landing = self.landing_blocks[if_true.index()];
        let invert = self.next_block() == Some(true_landing) && self.landing_blocks[if_false.index()] != true_landing;
        let target = if invert {
            self.label(if_false)
        } else {
            self.label(if_true)
        };
        if let BranchCondition::Float64(comparison) = condition {
            let condition = float64::double_condition(comparison);
            let condition = if invert { condition.invert() } else { condition };
            let (lhs, rhs) = (self.float_input(node, 0), self.float_input(node, 1));
            self.masm.branch_double(condition, lhs, rhs, target);
            if !invert {
                self.jump_to(if_false);
            }
            return;
        }
        let input = self.input(node, 0);
        let when = |condition: Condition| if invert { condition.invert() } else { condition };
        let scratch = self.pinned.scratch;
        match condition {
            BranchCondition::Truthy => {
                let low_bits = self.masm.new_label();
                self.emit_truthiness(input, low_bits, self.label(if_true), self.label(if_false));
                self.masm.bind(low_bits);
                self.masm
                    .branch_test32(when(Condition::NonZero), input, u32::MAX, target);
            }
            BranchCondition::Bool => self.masm.branch_test64(when(Condition::NonZero), input, 1, target),
            BranchCondition::Int32(comparison) => {
                let condition = when(speculation::int32_condition(comparison));
                match self.input_value(node, 1) {
                    InputValue::Register(rhs) => self.masm.branch32(condition, input, rhs, target),
                    InputValue::Constant(bits) => self.masm.branch32_imm(condition, input, bits as i32, target),
                }
            }
            BranchCondition::Int32Test { zero } => {
                let condition = when(if zero { Condition::Zero } else { Condition::NonZero });
                match self.input_value(node, 1) {
                    InputValue::Register(mask) => self.masm.branch_test32_register(condition, input, mask, target),
                    InputValue::Constant(bits) => self.masm.branch_test32(condition, input, bits as u32, target),
                }
            }
            BranchCondition::TaggedEquals { equal } => {
                let condition = when(if equal { Condition::Equal } else { Condition::NotEqual });
                self.branch_on_tagged_equality(condition, input, node, 1, target);
            }
            BranchCondition::Undefined => {
                self.masm
                    .branch64_imm(when(Condition::Equal), input, value::UNDEFINED as i64, target);
            }
            BranchCondition::Nullish => {
                self.branch_on_nullish(when(Condition::Equal), input, target);
            }
            BranchCondition::Object => {
                self.branch_on_tag(when(Condition::Equal), input, value::OBJECT_TAG, scratch, target);
            }
            BranchCondition::IdentityComparable => {
                let comparable = if invert { self.masm.new_label() } else { target };
                self.branch_if_identity_comparable(node, comparable);
                if invert {
                    self.masm.jump(target);
                    self.masm.bind(comparable);
                }
            }
            BranchCondition::ElementsKind(kind) => self.emit_branch_on_elements_kind(node, kind, target, invert),
            BranchCondition::IndexInBounds => {
                let count = self.input(node, 1);
                self.masm.branch32(when(Condition::Below), input, count, target);
            }
            BranchCondition::IndexInBothBounds => {
                let (first, second) = (self.input(node, 1), self.input(node, 2));
                let outside = if invert { target } else { self.masm.new_label() };
                self.masm.branch32_unless_below_both(input, first, second, outside);
                if !invert {
                    self.masm.jump(target);
                    self.masm.bind(outside);
                }
            }
            BranchCondition::Shape(_) => unreachable!("only refinements of shape switch cases test one shape"),
            BranchCondition::Float64(_) => unreachable!("float64 comparisons branch above"),
            BranchCondition::ArrayIterator(kind) => self.emit_branch_on_array_iterator(input, kind, target, invert),
            BranchCondition::Date => self.emit_branch_on_date(node, target, invert),
            BranchCondition::PlainNamedObject(shape) => {
                let layout = self.runtime.layout;
                let fail = if invert { target } else { self.masm.new_label() };
                if let Some(shape) = shape {
                    let field = Address::new(input, self.runtime.offsets.object_shape as i32);
                    self.masm
                        .branch32_memory_cell(Condition::NotEqual, &field, shape.compressed(), fail);
                }
                self.branch_on_block_class(input, layout.object_class, Condition::NotEqual, fail);
                self.branch_on_object_flags(
                    Condition::NonZero,
                    input,
                    layout.object_flags_preventing_direct_enumeration,
                    fail,
                );
                self.masm.branch32_memory_imm(
                    when(Condition::Equal),
                    &Address::new(input, layout.object_indexed_array_like_size as i32),
                    0,
                    target,
                );
                if !invert {
                    self.masm.bind(fail);
                }
            }
            BranchCondition::ProxyObject => {
                self.branch_on_block_class(
                    input,
                    self.runtime.layout.proxy_object_class,
                    when(Condition::Equal),
                    target,
                );
            }
            BranchCondition::OrdinaryIsExtensible => {
                let layout = self.runtime.layout;
                // NB: Without the offset of the internal methods, no object has the ordinary one here.
                if layout.class_object_methods == 0 {
                    self.jump_to(if_false);
                    return;
                }
                // NB: The method is null where it is the ordinary one.
                self.emit_load_class(scratch, input);
                self.masm
                    .load64(scratch, &Address::new(scratch, layout.class_object_methods as i32));
                self.masm.branch64_memory_imm(
                    when(Condition::Equal),
                    &Address::new(scratch, layout.object_methods_is_extensible as i32),
                    0,
                    target,
                );
            }
            BranchCondition::DataView => {
                self.branch_on_block_class(
                    input,
                    self.runtime.layout.data_view_class,
                    when(Condition::Equal),
                    target,
                );
            }
            BranchCondition::TypedArray => {
                self.branch_on_object_flags(
                    when(Condition::NonZero),
                    input,
                    self.runtime.layout.object_flag_is_typed_array,
                    target,
                );
            }
            BranchCondition::NoInheritedElements => {
                self.emit_branch_on_no_inherited_elements(input, self.temp(node, 0), target, invert);
            }
            BranchCondition::ArrayWithRealmArrayPrototypeAndNoNamedProperties => {
                self.emit_branch_on_array_with_realm_array_prototype_and_no_named_properties(
                    node, input, target, invert,
                );
            }
            BranchCondition::HoldsValidWatchpointSet => {
                let other = self.masm.new_label();
                let fail = if invert { target } else { other };
                self.masm.load64(scratch, &Address::new(input, 0));
                self.masm.branch_test64(Condition::Zero, scratch, u64::MAX, fail);
                self.branch_unless_prototype_chain_valid(scratch, fail);
                if !invert {
                    self.masm.jump(target);
                }
                self.masm.bind(other);
            }
            BranchCondition::MagicalLength | BranchCondition::Extensible | BranchCondition::HtmlDdaObject => {
                let flag = match condition {
                    BranchCondition::MagicalLength => self.runtime.layout.object_flag_has_magical_length,
                    BranchCondition::Extensible => self.runtime.layout.object_flag_is_extensible,
                    _ => self.runtime.layout.object_flag_is_htmldda,
                };
                self.branch_on_object_flags(when(Condition::NonZero), input, flag, target);
            }
            BranchCondition::NonNegativeInt32 => {
                // NB: The int32 tag, then zeros down to the sign bit.
                self.masm.shr64_imm(scratch, input, 31);
                self.masm.branch64_imm(
                    when(Condition::Equal),
                    scratch,
                    (u64::from(value::INT32_TAG) << 17) as i64,
                    target,
                );
            }
            BranchCondition::Int32Value => {
                self.branch_on_tag(when(Condition::Equal), input, value::INT32_TAG, scratch, target);
            }
            BranchCondition::Int32Payload => {
                // NB: As signed bits, int32s, booleans, null and undefined are above every other
                //     JS value. Keep NaN a double, as a boxed double passing this test must be an
                //     exact int32 (see Int32ToFloat64 in simplification).
                self.masm
                    .branch64_imm(when(Condition::GreaterThan), input, value::CANONICAL_NAN as i64, target);
            }
            BranchCondition::Int32OrBoolean => {
                // NB: The int32 tag follows the boolean tag.
                const _: () = assert!(value::INT32_TAG == value::BOOLEAN_TAG + 1);
                self.masm.shr64_imm(scratch, input, value::TAG_SHIFT);
                self.masm.sub32_imm(scratch, scratch, i32::from(value::BOOLEAN_TAG));
                self.masm
                    .branch32_imm(when(Condition::BelowOrEqual), scratch, 1, target);
            }
            BranchCondition::String => {
                self.branch_on_tag(when(Condition::Equal), input, value::STRING_TAG, scratch, target);
            }
            // For multi-part conditions, branch directly to either successor on
            // early exits. Let jump_to omit the final jump when its block is next.
            BranchCondition::Double => {
                self.emit_double_test(input, self.label(if_true));
                self.jump_to(if_false);
                return;
            }
            BranchCondition::Builtin(builtin) => {
                self.emit_builtin_test(node, input, builtin, self.label(if_true), self.label(if_false));
                self.jump_to(if_false);
                return;
            }
            BranchCondition::Accessor { getter } => {
                let no = self.label(if_false);
                self.branch_on_tag(Condition::NotEqual, input, value::ACCESSOR_TAG, scratch, no);
                if let Some(getter) = getter {
                    let accessor = self.temp(node, 0);
                    self.emit_unbox_cell(accessor, input);
                    let address = Address::new(accessor, self.runtime.offsets.accessor_getter as i32);
                    self.masm
                        .branch32_memory_cell(Condition::NotEqual, &address, getter.compressed(), no);
                }
                self.jump_to(if_true);
                return;
            }
            BranchCondition::PropertyIteratorCacheValid => {
                let keys = self.input(node, 1);
                self.emit_property_iterator_cache_test(node, input, keys, self.label(if_true), self.label(if_false));
                self.jump_to(if_true);
                return;
            }
            BranchCondition::HoleFillableArray => {
                self.branch_unless_plain_array(input, 0, self.label(if_false));
                self.jump_to(if_true);
                return;
            }
        }
        if !invert {
            self.jump_to(if_false);
        }
    }

    // Generic nodes.

    fn load_value(&mut self, dst: Gpr, source: ValueSource) -> Result<(), CompileFailure> {
        match source {
            ValueSource::Slot(operand) => self.load_raw_operand(dst, operand.raw())?,
            ValueSource::Int32(integer) => self.masm.move_imm64(dst, value::int32(integer)),
        }
        Ok(())
    }

    /// Loads frame slot `operand` (a raw operand from the bytecode, which may
    /// be absent) into `dst`, or the empty value if it is absent.
    fn load_raw_operand(&mut self, dst: Gpr, operand: u32) -> Result<(), CompileFailure> {
        if operand == crate::bytecode::Operand::INVALID {
            self.masm.move_imm64(dst, value::EMPTY);
            return Ok(());
        }
        if let Some(values) = self.slow_path_values
            && let Some(&index) = self.input_of_operand.get(&operand)
        {
            self.load_input(dst, values.node, index, &values.registers);
            return Ok(());
        }
        let address = self.slot_address(operand)?;
        self.masm.load64(dst, &address);
        Ok(())
    }

    /// Runs the slow path of the instruction at `pc` of `executable`, with
    /// its operands in their frame slots or, while `slow_path_values` is
    /// set, in the node's inputs. Returns where the first of the outputs
    /// that are SSA values is, in layout order.
    /// What the generic call of the `Generic` or `CallSlowPath` node `node` may assume of its callee (see
    /// `GenericCall`).
    fn generic_call_of(&self, node: NodeId) -> Option<u32> {
        match self.graph.node(node).op {
            Op::Generic { call, .. } | Op::CallSlowPath { call, .. } => call,
            _ => None,
        }
    }

    fn emit_generic(
        &mut self,
        opcode: crate::bytecode::OpCode,
        executable: u32,
        pc: u32,
        call: Option<u32>,
    ) -> Result<Option<OutputSource>, CompileFailure> {
        let call = call.and_then(|call| self.graph.generic_calls.get(call as usize).copied());
        if opcode == crate::bytecode::OpCode::Call && self.makes_dynamic_calls() {
            self.emit_generic_js_call(executable, pc, call)?;
            return Ok(None);
        }
        if opcode == crate::bytecode::OpCode::CallWithRestArguments
            && self.makes_dynamic_calls()
            && self.snapshot.executables[executable as usize].rest_parameter_is_only_forwarded
            && self.emit_rest_arguments_call(executable, pc, call)?
        {
            return Ok(None);
        }
        if matches!(
            opcode,
            crate::bytecode::OpCode::CallConstruct
                | crate::bytecode::OpCode::SuperCall
                | crate::bytecode::OpCode::SuperCallWithForwardedArguments
        ) && self.runtime.construct_stub != 0
        {
            self.emit_generic_construct(executable, pc, call)?;
            return Ok(None);
        }
        let decoded = self.decoded(executable, pc)?;
        let next_pc = decoded.next_pc();
        let call = slow_path_call(opcode).expect("generic nodes have a slow path");
        let address = match call {
            SlowPathCall::JitCall => self.runtime.jit_call,
            _ => self.slow_path_address(opcode),
        };
        if address == 0 {
            return Err(CompileFailure::MissingRuntimeHelper { opcode: Some(opcode) });
        }

        let arguments = M::ARGUMENT_GPRS;
        let mut ssa_output = None;
        match call {
            SlowPathCall::JitCall => {
                self.emit_frame_runtime_call_at(address, pc);
                self.emit_continuation_check(next_pc, &[]);
            }
            SlowPathCall::BinaryValues => {
                let (dst, lhs, rhs) = decoded
                    .instruction
                    .binary_operands()
                    .expect("binary slow path operands");
                let into_record = self.slow_path_values.is_some() && self.slow_path_ssa_outputs.contains(&dst.raw());
                let destination = if into_record {
                    ssa_output = Some(OutputSource::Record(self.locals.record));
                    self.local_address(self.locals.record)
                } else {
                    self.slot_address(dst.raw())?
                };
                self.masm.load_effective_address(arguments[2], &destination);
                self.load_value(arguments[3], lhs)?;
                self.load_value(arguments[4], rhs)?;
                self.masm.move_imm32(arguments[5], next_pc - pc);
                self.emit_slow_path_thunk_call(address, None, pc);
                self.emit_continuation_check(next_pc, &[]);
            }
            SlowPathCall::JumpValues => {
                let (lhs, rhs, true_target, false_target) =
                    decoded.instruction.jump_operands().expect("jump slow path operands");
                self.load_value(arguments[2], lhs)?;
                self.load_value(arguments[3], rhs)?;
                self.masm.move_imm32(arguments[4], true_target);
                self.masm.move_imm32(arguments[5], false_target);
                self.emit_slow_path_thunk_call(address, None, pc);
                self.emit_jump_target_check(pc, true_target, false_target);
            }
            SlowPathCall::Record => {
                ssa_output = self.emit_record_call(opcode, executable, pc, next_pc, address, None)?;
            }
        }
        Ok(ssa_output)
    }

    fn slow_path_address(&self, opcode: OpCode) -> u64 {
        let slow_path = self.runtime.slow_paths.get(opcode as usize).copied().flatten();
        slow_path.map_or(0, |slow_path| slow_path.address)
    }

    /// Makes `operands` the operands a slow path call of the instruction at
    /// `pc` reads, in the order of the node's inputs, and `ssa_outputs` the
    /// outputs it writes that are SSA values.
    fn slow_path_call_operands(
        &mut self,
        opcode: crate::bytecode::OpCode,
        executable: u32,
        pc: u32,
        operands: &mut ZoneVec<'_, u32>,
        ssa_outputs: &mut ZoneVec<'_, u32>,
    ) -> Result<(), CompileFailure> {
        operands.clear();
        ssa_outputs.clear();
        let outputs = ssa_outputs;
        let is_js_call = slow_path_call(opcode) == Some(SlowPathCall::JitCall);
        if is_js_call {
            let decoded = self.decoded(executable, pc)?;
            let call_operands = crate::builder::js_call_operands(decoded.instruction);
            call_operands.for_each_input(|operand| operands.push(operand));
            call_operands.for_each_output(|_, operand| outputs.push(operand));
        } else {
            let layout = slow_path_layout(opcode);
            for field in layout.fields {
                let operand = self.read_operand(executable, pc, field.instruction_offset)?;
                if field.role != OperandRole::Out {
                    operands.push(operand);
                }
                if field.role != OperandRole::In && operand != crate::bytecode::Operand::INVALID {
                    outputs.push(operand);
                }
            }
            if let Some(array) = layout.array {
                for element in 0..self.read_array_count(executable, pc, array)? {
                    operands.push(self.read_operand(executable, pc, array.instruction_offset + element)?);
                }
            }
        }
        let frame_layout = self.snapshot.executables[executable as usize].layout;
        outputs.retain(|operand| {
            crate::builder::is_ssa_slow_path_output(&frame_layout, crate::bytecode::Operand::from_raw(*operand))
        });
        Ok(())
    }

    /// Makes `slow_path_values` the operands of the slow path of `node`, in
    /// the node's inputs: `operands` are those of the inputs, in input order.
    fn set_slow_path_values(&mut self, node: NodeId, operands: &[u32], registers: InputRegisters) {
        // NB: Looking up each operand in a list would take time quadratic in the operand count of instructions like
        //     NewArray of a large array literal.
        self.input_of_operand.clear();
        for (index, operand) in operands.iter().enumerate() {
            self.input_of_operand.entry(*operand).or_insert(index);
        }
        self.slow_path_values = Some(SlowPathValues { node, registers });
    }

    /// A `CallSlowPath` node that is a call: runs the slow path of its
    /// instruction like a `Generic` node does, with the node's inputs as the
    /// operands, and puts the instruction's first output into the node's
    /// output register.
    fn emit_slow_path_call_on_values(
        &mut self,
        node: NodeId,
        opcode: crate::bytecode::OpCode,
        executable: u32,
        pc: u32,
    ) -> Result<(), CompileFailure> {
        let is_js_call = slow_path_call(opcode) == Some(SlowPathCall::JitCall);
        let (mut operands, mut ssa_outputs) = (self.spare_operands.take(), self.slow_path_ssa_outputs.take());
        self.slow_path_call_operands(opcode, executable, pc, &mut operands, &mut ssa_outputs)?;
        // NB: In an inlined callee, the slow path runs in the frames of the
        //     inlined calls, which compiled code pops again if it continues.
        let (registers, published) = self.emit_publish_frames_or_save_inputs(node)?;
        // NB: The runtime's call helper and the call stub read the operands
        //     of calls from the frame, and calls leave their result there.
        if is_js_call {
            self.emit_js_call_on_values(node, opcode, executable, pc, &operands, &registers)?;
            if let (Some(destination), Some(Location::Register(output))) =
                (ssa_outputs.first(), self.allocation.output(node))
            {
                let address = self.slot_address(*destination)?;
                self.masm.load64(Gpr(output), &address);
            }
            self.emit_pop_published_frames(published);
            (self.spare_operands, self.slow_path_ssa_outputs) = (operands, ssa_outputs);
            return Ok(());
        }
        self.set_slow_path_values(node, &operands, registers);
        self.slow_path_ssa_outputs = ssa_outputs;
        self.spare_operands = operands;
        let source = self.emit_generic(opcode, executable, pc, self.generic_call_of(node));
        self.slow_path_values = None;
        let source = source?;
        // NB: The value of a conditional jump is the control word, which is
        //     in the output register already.
        if let (Some(source), Some(Location::Register(output))) = (source, self.allocation.output(node)) {
            let output = Gpr(output);
            match source {
                OutputSource::Register(register) => self.masm.move64(output, register),
                OutputSource::Record(offset) => {
                    let record = self.local_address(offset);
                    self.masm.load64(output, &record);
                }
            }
        }
        self.emit_pop_published_frames(published);
        Ok(())
    }

    /// Save the registers needed by the call or its exits before publishing any inline frames.
    /// Return the locations of the inputs and the frames to pop after the call.
    fn emit_publish_frames_or_save_inputs(
        &mut self,
        node: NodeId,
    ) -> Result<(InputRegisters, slow_path_calls::PublishedFrames), CompileFailure> {
        let saved = slow_path_calls::slow_path_saved_registers_of::<M>(self.allocation.node(node));
        self.emit_save_registers(&saved);
        let (published, registers) = self.emit_publish_frames(node, &saved)?;
        Ok((registers, published))
    }

    /// Stores the values of the inputs of `node` to the frame slots of
    /// `operands`, the operands of an instruction in input order, for code
    /// that reads them from there. Constants too: the frames of inlined
    /// calls that slow paths run in are not initialized.
    /// Its inputs in registers are where `registers` says.
    pub(super) fn emit_store_operand_inputs(
        &mut self,
        node: NodeId,
        operands: &[u32],
        registers: &InputRegisters,
    ) -> Result<(), CompileFailure> {
        let scratch = self.pinned.scratch;
        for (index, operand) in operands.iter().enumerate() {
            if *operand == crate::bytecode::Operand::INVALID || self.input_is_in_slot(node, index, *operand) {
                continue;
            }
            self.load_input(scratch, node, index, registers);
            let address = self.slot_address(*operand)?;
            self.masm.store64(&address, scratch);
        }
        Ok(())
    }

    /// Whether input `index` of `node` is a value that lives in slot `operand` of the running frame, so that storing it
    /// there would change nothing.
    pub(super) fn input_is_in_slot(&self, node: NodeId, index: usize, operand: u32) -> bool {
        self.allocation.inputs(node)[index] == Location::Frame(operand) && !self.publishes_frames(node)
    }

    /// Puts `pc` in `register` and makes it the program counter of the running frame, which is where stack traces show
    /// it.
    pub(super) fn emit_program_counter(&mut self, pc: u32, register: Gpr) {
        let program_counter = self.frame_field(self.runtime.offsets.execution_context_program_counter);
        self.masm.move_imm32(register, pc);
        self.masm.store32(&program_counter, register);
    }

    /// Calls the slow path at `address`, whose arguments after the first three are in their registers, for the
    /// instruction at `pc` (see `SlowPathThunk`).
    fn emit_slow_path_thunk_call(&mut self, address: u64, bytecode_address: Option<u64>, pc: u32) {
        let known = self
            .slow_path_thunks
            .iter()
            .find(|thunk| thunk.address == address && thunk.bytecode_address == bytecode_address)
            .map(|thunk| thunk.label);
        let label = known.unwrap_or_else(|| {
            let label = self.masm.new_label();
            self.slow_path_thunks.push(SlowPathThunk {
                label,
                address,
                bytecode_address,
            });
            label
        });
        self.masm.move_imm32(M::ARGUMENT_GPRS[1], pc);
        self.masm.call(label);
    }

    /// The thunks of the slow path calls that were emitted.
    fn emit_slow_path_thunks(&mut self) {
        let thunks = self.slow_path_thunks.take();
        if !thunks.is_empty() {
            self.annotate(CodeAnnotation::Tail("slow path thunks"));
        }
        let arguments = M::ARGUMENT_GPRS;
        for thunk in thunks {
            self.masm.bind(thunk.label);
            let program_counter = self.frame_field(self.runtime.offsets.execution_context_program_counter);
            self.masm.store32(&program_counter, arguments[1]);
            if let Some(bytecode_address) = thunk.bytecode_address {
                self.masm.move_imm64(arguments[2], bytecode_address);
                self.masm.add64(arguments[2], arguments[2], arguments[1]);
            }
            self.masm.move64(arguments[0], self.pinned.vm);
            self.masm.jump_absolute(thunk.address);
        }
    }

    /// Calls the slow path of a `CallSlowPath` node with the values of the
    /// node's inputs as its operands, and returns where its outputs are.
    /// Its inputs in registers are where `registers` says.
    pub(super) fn emit_slow_path_call_with_inputs(
        &mut self,
        node: NodeId,
        registers: &InputRegisters,
    ) -> Result<Option<OutputSource>, CompileFailure> {
        let Op::CallSlowPath {
            opcode, executable, pc, ..
        } = self.graph.node(node).op
        else {
            unreachable!("only slow path calls take their operands as inputs");
        };
        // NB: Slow paths that take their operands by value run like those of
        //     calls, with the saves area for the inputs in saved registers.
        if slow_path_call(opcode) != Some(SlowPathCall::Record) {
            let (mut operands, mut ssa_outputs) = (self.spare_operands.take(), self.slow_path_ssa_outputs.take());
            self.slow_path_call_operands(opcode, executable, pc, &mut operands, &mut ssa_outputs)?;
            // NB: The runtime's call helper and the call stub read the
            //     operands of calls from the frame, and calls leave their
            //     result there.
            if slow_path_call(opcode) == Some(SlowPathCall::JitCall) {
                self.emit_js_call_on_values(node, opcode, executable, pc, &operands, registers)?;
                let destination = ssa_outputs.first().copied();
                (self.spare_operands, self.slow_path_ssa_outputs) = (operands, ssa_outputs);
                let Some(destination) = destination else {
                    return Ok(None);
                };
                let result = M::RETURN_GPRS[0];
                let address = self.slot_address(destination)?;
                self.masm.load64(result, &address);
                return Ok(Some(OutputSource::Register(result)));
            }
            self.set_slow_path_values(node, &operands, *registers);
            self.slow_path_ssa_outputs = ssa_outputs;
            self.spare_operands = operands;
            let source = self.emit_generic(opcode, executable, pc, self.generic_call_of(node));
            self.slow_path_values = None;
            return source;
        }
        let decoded = self.decoded(executable, pc)?;
        let address = self.slow_path_address(opcode);
        if address == 0 {
            return Err(CompileFailure::MissingRuntimeHelper { opcode: Some(opcode) });
        }
        self.emit_record_call(
            opcode,
            executable,
            pc,
            decoded.next_pc(),
            address,
            Some((node, registers)),
        )
    }

    /// Loads the boxed value of input `index` of `node` into `dst`, with its
    /// inputs in registers where `registers` says.
    pub(super) fn load_input(&mut self, dst: Gpr, node: NodeId, index: usize, registers: &InputRegisters) {
        let input = self.graph.node(node).inputs[index];
        let repr = self.graph.node(input).repr.unwrap_or(crate::code::Repr::Tagged);
        match self.allocation.inputs(node)[index] {
            Location::Register(register) => {
                let saved_at = match (registers, register_of(register)) {
                    (InputRegisters::Saved(saved), Register::General(gpr)) => saved
                        .iter()
                        .position(|saved| *saved == gpr)
                        .map(|position| self.locals.saves + 8 * position as u32),
                    (InputRegisters::Saved(_), Register::Float(_)) => None,
                    (InputRegisters::Dumped, Register::General(gpr)) => Some(self.locals.dump + 8 * u32::from(gpr.0)),
                    (InputRegisters::Dumped, Register::Float(fpr)) => {
                        Some(self.locals.dump + 8 * (self.gpr_dump_count + u32::from(fpr.0)))
                    }
                };
                match saved_at {
                    Some(offset) => {
                        let address = self.local_address(offset);
                        self.masm.load64(dst, &address);
                        self.emit_box(dst, dst, repr);
                    }
                    None => self.emit_box_register(dst, register, repr),
                }
            }
            Location::Stack(slot) => {
                let address = self.spill_address(slot);
                self.masm.load64(dst, &address);
                self.emit_box(dst, dst, repr);
            }
            Location::Constant(bits, _) => {
                let boxed_repr = if repr == Repr::Pointer {
                    Repr::Pointer
                } else {
                    Repr::Tagged
                };
                self.move_constant(dst, value::boxed_constant(bits, repr), boxed_repr);
            }
            // NB: Nodes that publish no frames run in the compiled function's frame.
            Location::Frame(slot) if !self.publishes_frames(node) => {
                let address = self.frame_home_address(self.pinned.frame, slot);
                self.masm.load64(dst, &address);
            }
            Location::Frame(slot) => self.emit_load_frame_home(dst, slot),
        }
    }

    /// Calls a slow path that takes its operands as `slow_path_layout()`
    /// describes.
    /// With `inputs` (a `CallSlowPath` node and the registers saved around
    /// it), the operands it reads are the node's inputs in layout order, and
    /// its outputs stay where the slow path left them, which this returns.
    /// Otherwise they are in their frame slots.
    fn emit_record_call(
        &mut self,
        opcode: crate::bytecode::OpCode,
        executable: u32,
        pc: u32,
        next_pc: u32,
        address: u64,
        inputs: Option<(NodeId, &InputRegisters)>,
    ) -> Result<Option<OutputSource>, CompileFailure> {
        let layout = slow_path_layout(opcode);
        let arguments = M::ARGUMENT_GPRS;
        let scratch = self.pinned.scratch;
        let mut operands = self.spare_operands.take();
        operands.clear();
        for field in layout.fields {
            operands.push(self.read_operand(executable, pc, field.instruction_offset)?);
        }

        // Inputs passed by value: in the remaining argument registers, then on the stack.
        let (is_by_value, first_register): (fn(&crate::bytecode::SlowPathField) -> bool, usize) = match layout.abi {
            SlowPathAbi::Scalar => (|field| field.role == OperandRole::In, 3),
            SlowPathAbi::ScalarInputs => (|field| field.role != OperandRole::Out, 4),
            SlowPathAbi::Record => (|_| false, 4),
        };
        // NB: The inputs of a slow path call are the operands of the fields
        //     that are not outputs, then the array's.
        let input_index = |field: usize| {
            layout.fields[..field]
                .iter()
                .filter(|field| field.role != OperandRole::Out)
                .count()
        };
        let load = |codegen: &mut Self, dst: Gpr, operand: u32, input: usize| match inputs {
            Some((node, registers)) => {
                codegen.load_input(dst, node, input, registers);
                Ok(())
            }
            None => codegen.load_raw_operand(dst, operand),
        };
        let by_value_fields = (0..layout.fields.len()).filter(|index| is_by_value(&layout.fields[*index]));
        for (index, field) in by_value_fields.enumerate() {
            let (operand, input) = (operands[field], input_index(field));
            match arguments.get(first_register + index) {
                Some(register) => load(self, *register, operand, input)?,
                None => {
                    load(self, scratch, operand, input)?;
                    let stack_index = (first_register + index - arguments.len()) as u32;
                    let address = self.local_address(8 * stack_index);
                    self.masm.store64(&address, scratch);
                }
            }
        }

        // The record of every operand value; inputs are filled in here.
        if layout.abi == SlowPathAbi::Record {
            for (index, (field, operand)) in layout.fields.iter().zip(operands.iter()).enumerate() {
                if field.role != OperandRole::Out {
                    load(self, scratch, *operand, input_index(index))?;
                    let address = self.local_address(self.locals.record + 8 * index as u32);
                    self.masm.store64(&address, scratch);
                }
            }
            if let Some(array) = layout.array {
                let count = self.read_array_count(executable, pc, array)?;
                let first_input = input_index(layout.fields.len());
                for element in 0..count {
                    let operand = self.read_operand(executable, pc, array.instruction_offset + element)?;
                    load(self, scratch, operand, first_input + element as usize)?;
                    let index = layout.fields.len() as u32 + element;
                    let address = self.local_address(self.locals.record + 8 * index);
                    self.masm.store64(&address, scratch);
                }
            }
        }
        if layout.abi != SlowPathAbi::Scalar {
            let record = self.local_address(self.locals.record);
            self.masm.load_effective_address(arguments[3], &record);
        }
        let bytecode_address = self.snapshot.executables[executable as usize].bytecode_address;
        if bytecode_address.checked_add(u64::from(pc)).is_none() {
            return Err(CompileFailure::InvalidBytecode {
                pc,
                reason: "instruction address overflows",
            });
        }
        self.emit_slow_path_thunk_call(address, Some(bytecode_address), pc);

        // Outputs come back in the second return register (scalar) or in the record.
        let source_of = |codegen: &Self, index: usize| match layout.abi {
            SlowPathAbi::Scalar => OutputSource::Register(M::RETURN_GPRS[1]),
            _ => OutputSource::Record(codegen.locals.record + 8 * index as u32),
        };
        let outputs = (0..layout.fields.len()).filter(|index| {
            layout.fields[*index].role != OperandRole::In && operands[*index] != crate::bytecode::Operand::INVALID
        });
        if inputs.is_some() {
            let first = outputs.clone().next().map(|index| source_of(self, index));
            self.spare_operands = operands;
            self.emit_continuation_check(next_pc, &[]);
            return Ok(first);
        }
        // NB: Outputs that are SSA values stay where the slow path left them.
        let is_ssa = |codegen: &Self, operand: u32| {
            codegen.slow_path_values.is_some() && codegen.slow_path_ssa_outputs.contains(&operand)
        };
        let first_ssa_output = outputs
            .clone()
            .find(|index| is_ssa(self, operands[*index]))
            .map(|index| source_of(self, index));
        // NB: The frame outputs, then the outputs that are also inputs.
        let mut stored = self.spare_outputs.take();
        stored.clear();
        stored.extend(
            outputs
                .clone()
                .filter(|index| !is_ssa(self, operands[*index]))
                .map(|index| (source_of(self, index), operands[index])),
        );
        let frame_output_count = stored.len();
        stored.extend(
            outputs
                .filter(|index| layout.fields[*index].role == OperandRole::InOut)
                .map(|index| (source_of(self, index), operands[index])),
        );
        self.spare_operands = operands;
        let (frame_outputs, input_outputs) = stored.split_at(frame_output_count);
        self.emit_continuation_check_with_outputs(next_pc, frame_outputs, input_outputs)?;
        self.spare_outputs = stored;
        Ok(first_ssa_output)
    }

    /// Stores slow path outputs to their frame slots.
    fn store_outputs(&mut self, outputs: &[(OutputSource, u32)]) -> Result<(), CompileFailure> {
        // The control word stays in the first return register.
        let temp = M::ARGUMENT_GPRS[1];
        debug_assert_ne!(temp, M::RETURN_GPRS[0]);
        for (source, operand) in outputs {
            let address = self.slot_address(*operand)?;
            match source {
                OutputSource::Register(register) => self.masm.store64(&address, *register),
                OutputSource::Record(offset) => {
                    let record = self.local_address(*offset);
                    self.masm.load64(temp, &record);
                    self.masm.store64(&address, temp);
                }
            }
        }
        Ok(())
    }

    fn emit_continuation_check(&mut self, next_pc: u32, outputs: &[(OutputSource, u32)]) {
        self.emit_continuation_check_with_outputs(next_pc, outputs, &[])
            .expect("outputs of value slow paths have valid slots");
    }

    /// Continues if the control word in the first return register is a
    /// continuation at `next_pc`, after storing `outputs`. Otherwise stores
    /// `input_outputs` back if the frame is still running (as the interpreter
    /// does on exceptions) and returns to the caller.
    fn emit_continuation_check_with_outputs(
        &mut self,
        next_pc: u32,
        outputs: &[(OutputSource, u32)],
        input_outputs: &[(OutputSource, u32)],
    ) -> Result<(), CompileFailure> {
        let leave = self.new_leave_stub(input_outputs);
        self.branch_unless_continuing(next_pc, leave);
        self.store_outputs(outputs)
    }

    /// Record the current node's frame state now, even when the branch to
    /// the stub will be emitted out of line.
    fn new_leave_stub(&mut self, input_outputs: &[(OutputSource, u32)]) -> Label {
        let label = self.masm.new_label();
        self.leave_stubs.push(LeaveStub {
            label,
            leave_frame: self.leave_frame,
            input_outputs: self.work.alloc_slice_copy(input_outputs),
            leave_arguments: self.work.alloc_slice_copy(&self.leave_arguments),
        });
        label
    }

    fn branch_unless_continuing(&mut self, next_pc: u32, leave: Label) {
        self.masm.branch64_imm(
            Condition::NotEqual,
            M::RETURN_GPRS[0],
            (CONTINUATION_BIT | u64::from(next_pc)) as i64,
            leave,
        );
    }

    /// The node whose frame state a slow path of `node` writes when it does
    /// not continue in compiled code: `node` itself, if its frame state is
    /// one of the compiled function's frame (not of inlined calls, which
    /// write their frames before their slow paths run) that lists values.
    fn leave_frame_of(&self, node: NodeId) -> Option<NodeId> {
        let frame_state = self.graph.frame_state(self.graph.node(node).frame_state?);
        if frame_state.parent.is_some() {
            // NB: Slow paths and calls in inlined callees run in their
            //     published frames, and an exception they throw may be caught
            //     further out, where the interpreter reads the frames. (The
            //     slow paths of fast paths run in frames written in full.)
            return lowering_info::lowering_info(self.graph.node(node))
                .may_leave_from_inlined_callee
                .then_some(node);
        }
        (frame_state.executable == 0 && !frame_state.values.is_empty()).then_some(node)
    }

    /// The out of line code of a slow path call that did not continue.
    fn emit_leave_stub(&mut self, stub: LeaveStub<'a>) -> Result<(), CompileFailure> {
        self.masm.bind(stub.label);
        if let Some(node) = stub.leave_frame {
            if !stub.input_outputs.is_empty() {
                self.emit_store_input_outputs(stub.input_outputs)?;
            }
            if stub.leave_arguments.is_empty() {
                self.emit_catch_in_frame(node)?;
            }
            // NB: The site has the values in registers that a slow path saved in the saves area.
            let index = u32::try_from(self.sites.len()).expect("site count fits in u32");
            self.sites.push((node, SiteKind::Leave));
            let leave_tail = self.leave_tail;
            self.masm.jump_passing_index(index, leave_tail);
            return Ok(());
        }
        if !stub.input_outputs.is_empty() {
            self.emit_store_input_outputs(stub.input_outputs)?;
        }
        self.leave_arguments.assign(stub.leave_arguments);
        self.emit_leave_after_slow_path();
        Ok(())
    }

    /// Continues in the catch entry of the handler that caught an exception
    /// thrown at `node` in the compiled function's frame,
    /// if the handler has one (see `builder::osr`): writes the values of the
    /// node's frame state into the frame like `translate::leave()` does,
    /// runs the handler's `Catch`, and jumps to the entry, which loads the
    /// values back. Anything else falls through to the leave, as does every
    /// exception once the code is invalidated.
    ///
    /// NB: Unlike the runtime, this leaves the dead registers and locals
    ///     alone, which would take a store each at every such leave. Compiled
    ///     code keeps running, and whatever leaves it later writes a whole
    ///     frame state, which clears them before the interpreter sees the
    ///     frame.
    fn emit_catch_in_frame(&mut self, node: NodeId) -> Result<(), CompileFailure> {
        let Some((handler_pc, exception_dst, entry_pc, entry)) = self.catch_entry_of(node)? else {
            return Ok(());
        };
        let mut values = self.spare_frame_values.take();
        self.with_site_source(node, SiteKind::Leave, |site| site.root_frame_values(&mut values))?;
        let writable = |location: &ValueLocation| {
            !matches!(
                location,
                ValueLocation::ArgumentsObject { .. } | ValueLocation::VirtualObject(_)
            )
        };
        if !values
            .iter()
            .all(|(slot, location)| *slot != CALLEE_SLOT && writable(location))
        {
            self.spare_frame_values = values;
            return Ok(());
        }
        let leave = self.masm.new_label();
        let invalidated = self.masm.patchable_nop();
        self.invalidation_points.push((invalidated, leave));
        // NB: The slow path routed the exception to the handler, in this
        //     frame (see `handle_asm_exception()`).
        self.masm
            .branch64_imm(Condition::NotEqual, M::RETURN_GPRS[0], i64::from(handler_pc), leave);
        // NB: While a slow path runs in the frames of inlined calls, the
        //     frame register holds the innermost one, which the exception
        //     unwound.
        let (scratch, root_frame) = (self.pinned.scratch, M::RETURN_GPRS[1]);
        self.masm.load64(
            scratch,
            &Address::new(self.pinned.vm, self.runtime.offsets.vm_running_execution_context as i32),
        );
        let root_frame_local = self.local_address(self.locals.root_frame);
        self.masm.load64(root_frame, &root_frame_local);
        self.masm.branch64(Condition::NotEqual, scratch, root_frame, leave);
        let pending_exception = Address::new(
            root_frame,
            checked_i32(u64::from(self.runtime.offsets.execution_context_slots) + 8 * u64::from(EXCEPTION_REGISTER))?,
        );
        self.masm.load64(scratch, &pending_exception);
        self.masm
            .branch64_imm(Condition::Equal, scratch, value::EMPTY as i64, leave);
        self.masm.move64(self.pinned.frame, root_frame);
        // NB: The values in registers that a slow path saved are in the saves area.
        self.emit_register_dump();
        // NB: Like the runtime, initializes a frame that nothing observed
        //     yet before writing the frame state into it.
        let initialized = self.masm.new_label();
        self.branch_if_frame_initialized(initialized);
        let stub = *self
            .frame_initialization_stub
            .get_or_insert_with(|| self.masm.new_label());
        self.masm.call(stub);
        self.masm.bind(initialized);
        let value = M::RETURN_GPRS[0];
        let number = M::ARGUMENT_FPRS[0];
        for (slot, location) in &*values {
            match *location {
                ValueLocation::Constant(bits) => self.masm.move_imm64(value, bits),
                ValueLocation::Cell { cell, tag } => {
                    let cell = self.embedded.cell(cell);
                    let constant = match tag {
                        0 => CellConstant::address(cell),
                        tag => CellConstant::value(self.cell_encoding.value_of(cell, tag)),
                    };
                    self.masm.move_cell(value, constant);
                }
                ValueLocation::Register(register, Repr::Float64) => {
                    let address =
                        self.local_address(self.locals.dump + 8 * (self.gpr_dump_count + u32::from(register)));
                    self.masm.load_double(number, &address);
                    self.box_number(value, number);
                }
                ValueLocation::Register(register, repr) => {
                    let address = self.local_address(self.locals.dump + 8 * u32::from(register));
                    self.masm.load64(value, &address);
                    self.emit_box(value, value, repr);
                }
                ValueLocation::Stack(offset, Repr::Float64) => {
                    self.masm.load_double(number, &Address::new(M::FRAME_POINTER, offset));
                    self.box_number(value, number);
                }
                ValueLocation::Stack(offset, repr) => {
                    self.masm.load64(value, &Address::new(M::FRAME_POINTER, offset));
                    self.emit_box(value, value, repr);
                }
                ValueLocation::Frame(slot) => {
                    let address = self.slot_address(slot)?;
                    self.masm.load64(value, &address);
                }
                ValueLocation::ArgumentsObject { .. } | ValueLocation::VirtualObject(_) => {
                    unreachable!("frame states with objects to create leave through the runtime")
                }
            }
            let address = self.slot_address(*slot)?;
            self.masm.store64(&address, value);
        }
        // The handler's Catch.
        let exception = self.slot_address(EXCEPTION_REGISTER)?;
        self.masm.load64(value, &exception);
        let dst = self.slot_address(exception_dst)?;
        self.masm.store64(&dst, value);
        self.masm.move_imm64(value, value::EMPTY);
        self.masm.store64(&exception, value);
        // NB: The entry continues the frame there, like the interpreter's
        //     entry after a Catch (see `enter_jit_code_with_frame_in_memory()`).
        let program_counter = self.frame_field(self.runtime.offsets.execution_context_program_counter);
        self.masm.store_imm32(&program_counter, entry_pc);
        let entry = self.label(entry);
        self.masm.jump(entry);
        self.masm.bind(leave);
        self.spare_frame_values = values;
        Ok(())
    }

    /// The pc of the handler that catches exceptions thrown at `node` in the
    /// compiled function's frame, the slot its `Catch` stores the exception
    /// in, and the pc and block of its catch entry, if it has one.
    fn catch_entry_of(&mut self, node: NodeId) -> Result<Option<(u32, u32, u32, BlockId)>, CompileFailure> {
        let frame_state = self.graph.node(node).frame_state.expect("leaves have a frame state");
        let root = self
            .graph
            .frame_state_chain(frame_state)
            .last()
            .expect("a frame state chain is not empty");
        let pc = self.graph.frame_state(root).pc;
        // NB: Handler ranges do not overlap.
        let Some(handler) = self.snapshot[self.snapshot.executables[0].exception_handlers]
            .iter()
            .find(|handler| handler.start_offset <= pc && pc < handler.end_offset)
        else {
            return Ok(None);
        };
        let catch = self.decoded(0, handler.handler_offset)?;
        let Instruction::Catch { dst, .. } = catch.instruction else {
            return Ok(None);
        };
        let entry = self
            .graph
            .osr_entries
            .iter()
            .find(|(entry_pc, _)| *entry_pc == catch.next_pc())
            .map(|(_, block)| *block);
        Ok(entry.map(|entry| (handler.handler_offset, dst.raw(), catch.next_pc(), entry)))
    }

    /// Stores the outputs of a slow path that are also its inputs back if
    /// the frame still runs, as the interpreter does on exceptions.
    fn emit_store_input_outputs(&mut self, input_outputs: &[(OutputSource, u32)]) -> Result<(), CompileFailure> {
        let scratch = self.pinned.scratch;
        let skip = self.masm.new_label();
        self.masm.load64(
            scratch,
            &Address::new(self.pinned.vm, self.runtime.offsets.vm_running_execution_context as i32),
        );
        self.masm
            .branch64(Condition::NotEqual, scratch, self.pinned.frame, skip);
        self.store_outputs(input_outputs)?;
        self.masm.bind(skip);
        Ok(())
    }

    /// The comparison jump slow paths return one of the two targets, unless
    /// an exception moved the running execution context elsewhere.
    fn emit_jump_target_check(&mut self, pc: u32, true_target: u32, false_target: u32) {
        let control = M::RETURN_GPRS[0];
        let scratch = self.pinned.scratch;
        let leave = self.masm.new_label();
        let done = self.masm.new_label();
        self.masm.load64(
            scratch,
            &Address::new(self.pinned.vm, self.runtime.offsets.vm_running_execution_context as i32),
        );
        self.masm
            .branch64(Condition::NotEqual, scratch, self.pinned.frame, leave);
        let program_counter = self.frame_field(self.runtime.offsets.execution_context_program_counter);
        self.masm
            .branch32_memory_imm(Condition::NotEqual, &program_counter, pc as i32, leave);
        self.masm
            .branch64_imm(Condition::Equal, control, i64::from(true_target), done);
        self.masm
            .branch64_imm(Condition::Equal, control, i64::from(false_target), done);
        self.masm.bind(leave);
        if self.leave_frame.is_some() {
            let stub = self.masm.new_label();
            self.leave_stubs.push(LeaveStub {
                label: stub,
                leave_frame: self.leave_frame,
                input_outputs: &[],
                leave_arguments: &[],
            });
            self.masm.jump(stub);
        } else {
            self.emit_leave_after_slow_path();
        }
        self.masm.bind(done);
    }

    /// Returns to the caller after a slow path did not continue as expected:
    /// `ExitInterpreter` for a negative control word, `Resume` otherwise. A
    /// continuation elsewhere in the frame is stored as the frame's pc first.
    fn emit_leave_after_slow_path(&mut self) {
        let control = M::RETURN_GPRS[0];
        let exit_interpreter = self.exit_interpreter;
        let resume = self.resume;
        self.masm
            .branch64_imm(Condition::LessThan, control, 0, exit_interpreter);
        // The interpreter continues with the frame, which needs the
        // arguments object the code never created.
        if !self.leave_arguments.is_empty() {
            let scratch = self.pinned.scratch;
            let arguments = M::ARGUMENT_GPRS;
            self.masm.move64(scratch, control);
            let mapped = self.leave_arguments[0].1;
            let root_frame = self.local_address(self.locals.root_frame);
            self.masm.move64(arguments[0], self.pinned.vm);
            self.masm.load64(arguments[1], &root_frame);
            self.masm.move_imm32(arguments[2], u32::from(mapped));
            self.masm.call_absolute(self.runtime.create_arguments);
            self.masm.load64(arguments[1], &root_frame);
            for index in 0..self.leave_arguments.len() {
                let slot = self.leave_arguments[index].0;
                let offset = u64::from(self.runtime.offsets.execution_context_slots) + 8 * u64::from(slot);
                let address = StoreAddress::outside_heap(Address::new(
                    arguments[1],
                    checked_i32(offset).expect("frame state slots are in the frame"),
                ));
                self.masm.store64(&address, M::RETURN_GPRS[0]);
            }
            self.masm.move64(control, scratch);
        }
        self.masm
            .branch_test64(Condition::Zero, control, CONTINUATION_BIT, resume);
        let program_counter = self.frame_field(self.runtime.offsets.execution_context_program_counter);
        self.masm.store32(&program_counter, control);
        self.masm.jump(resume);
    }
}

// NB: The tests that run generated code natively only exist for x86-64 hosts,
//     and leave the machinery that runs the code unused elsewhere.
#[cfg(test)]
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
mod tests;
