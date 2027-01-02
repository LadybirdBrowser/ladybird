/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Installed JIT code and the JIT state of an executable.

use core::cell::{Cell, OnceCell, RefCell};
use core::ops::ControlFlow;

use ak::Zone;
use libgc_api::Trace;
pub use libjs_abi::INLINED_CALL_SITE_BIT;
use libjs_jit::artifact::{Artifact, FrameView, Layout, Patch, SiteView};
use libjs_jit::bytecode::{EnvironmentCoordinate, OperandRole, decode_instruction};
pub use libjs_jit::code::JitStatus as EntryStatus;
use libjs_jit::code::{EmbeddedCell, ExitKind};
use libjs_jit::relocation::{self, CellEncoding};

use super::allocation::SampleSlots;
use super::data_memory::DataMemory;
use super::entry_table::{JIT_ENTRY_SLOT_MASK, JitEntryTable, NO_JIT_ENTRY_SLOT};
use super::executable_memory::ExecutableMemory;
use super::translate::Destination;
use crate::bytecode::executable::{Executable, PropertyLookupCache, PropertyLookupCacheTier};
use crate::fast_hash::HashMap;
use crate::gc::defer_gc::DeferGc;
use crate::gc::gc_ref_cell::ref_cell_for_trace;
use crate::gc::owned::{OwnedRefCell, borrow_owned_mut};
use crate::gc::sweep::Sweep;
use crate::gc::visitor::Visitor;
use crate::interpreter::vm::Vm;
use crate::jit_hints::{RefusalReason, keeps_shape_exit};
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::execution_context::ExecutionContext;
use crate::layout::function_object::EcmascriptFunctionObject;
use crate::layout::object::Object;
use crate::layout::property_lookup_cache::PropertyLookupCacheEntryType;
use crate::layout::realm::Realm;
use crate::layout::shape::Shape;
use crate::layout::value::Value;
use crate::runtime::native_javascript_backed_function::NativeJavaScriptBackedFunction;

/// What JIT code returns, in two registers by the SysV and AAPCS64 ABIs.
#[repr(C)]
pub struct JitResult {
    pub value: u64,
    pub status: EntryStatus,
}

/// `entry(VM*, ExecutionContext* frame)`: the frame is fully built for its executable, at pc 0 with Enter not run yet
/// (or, for an on-stack replacement entry, at the loop back edge the entry is for).
#[cfg(not(all(target_arch = "x86_64", windows)))]
pub type JitEntry = unsafe extern "C" fn(*const Vm, *mut ExecutionContext) -> JitResult;
#[cfg(all(target_arch = "x86_64", windows))]
pub type JitEntry = unsafe extern "sysv64" fn(*const Vm, *mut ExecutionContext) -> JitResult;

/// `JitResult trampoline(VM*, ExecutionContext* frame, JitEntry entry)`: how native code calls JIT code (see
/// `libjs_jit::codegen::generate_entry_trampoline()`), which expects the VM in its pinned register.
#[cfg(not(all(target_arch = "x86_64", windows)))]
pub type EntryTrampoline = unsafe extern "C" fn(*const Vm, *mut ExecutionContext, JitEntry) -> JitResult;
// NB: JIT code uses the System V calling convention on Windows too. Native code that calls it with that convention
//     keeps the registers that are callee-saved only on Windows, and gets the result in two registers.
#[cfg(all(target_arch = "x86_64", windows))]
pub type EntryTrampoline = unsafe extern "sysv64" fn(*const Vm, *mut ExecutionContext, JitEntry) -> JitResult;

/// Where an executable is in its JIT compilation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CompileState {
    /// Not compiled, or the code was discarded.
    None = 0,
    /// A compile job for the executable is running on a compile thread.
    Queued = 1,
    Installed = crate::layout::executable::JIT_COMPILE_STATE_INSTALLED,
    /// The code was discarded while JIT code was still running frames of it. It stays attached (but is not entered)
    /// until no live frame of the executable is run by JIT code.
    Discarding = 3,
    /// The executable is never compiled (again).
    Refused = 4,
}

impl CompileState {
    fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::None,
            1 => Self::Queued,
            2 => Self::Installed,
            3 => Self::Discarding,
            4 => Self::Refused,
            _ => unreachable!("{value} is not a compile state"),
        }
    }
}

/// An executable of a compile job's snapshot, by index. Index 0 is the compiled executable (without a function); the
/// others are inlining candidates, whose frames exits materialize.
#[derive(Clone, Trace)]
pub struct SnapshotExecutable {
    pub executable: Gc<Executable>,
    pub function: Option<InlinedFunction>,
    /// How many sites where JIT code exited the executable had recorded when the code was compiled, which the code
    /// knew of (see `Executable::add_jit_exit_site()`). The sites are only ever appended to.
    #[gc(untraced)]
    pub known_exit_sites: usize,
    /// For the compiled executable, how many sites in inlined builtins it had recorded then.
    #[gc(untraced)]
    pub known_builtin_exit_sites: usize,
    /// The size of each property lookup cache of the executable when the code was compiled (see
    /// `speculated_cache_size()`): how many shapes the code speculated on there.
    #[gc(untraced)]
    pub property_cache_sizes: Box<[u8]>,
}

/// How many entries of a property lookup cache compiled code speculates on, or `u8::MAX` once the cache is megamorphic,
/// so that it no longer grows.
pub fn speculated_cache_size(cache: &PropertyLookupCache) -> u8 {
    if cache.tier() == PropertyLookupCacheTier::Megamorphic {
        return u8::MAX;
    }
    let entries = cache
        .entries()
        .filter(|entry| entry.entry_type != PropertyLookupCacheEntryType::Empty)
        .count();
    u8::try_from(entries).expect("caches that are not megamorphic have few entries")
}

/// The property lookup cache that the instruction at `pc` of `bytecode` speculates on (see
/// `Instruction::property_lookup_cache()`), if it has one.
fn speculated_property_lookup_cache_index(bytecode: &[u8], pc: u32) -> Option<u32> {
    // NB: A zone takes no memory before it gives some out, and it gives out memory only for the array of an
    //     instruction, which no instruction with a property lookup cache has.
    let zone = Zone::new(DECODED_ARRAY_LIMIT, c"LibJS decoded instruction");
    decode_instruction(bytecode, pc, &zone)
        .ok()?
        .instruction
        .property_lookup_cache()
}

/// The role of `slot` in the instruction at `pc` of `bytecode`, if the instruction writes it.
fn role_of_written_slot(bytecode: &[u8], pc: u32, slot: u32) -> Option<OperandRole> {
    let zone = Zone::new(DECODED_ARRAY_LIMIT, c"LibJS decoded instruction");
    let decoded = decode_instruction(bytecode, pc, &zone).expect("frames are at valid instructions");
    let mut written = None;
    decoded.instruction.for_each_operand(|operand, role| {
        if role.is_written() && operand.raw() == slot && written != Some(OperandRole::InOut) {
            written = Some(role);
        }
    });
    written
}

/// The most memory the array of one decoded instruction takes.
const DECODED_ARRAY_LIMIT: usize = 1 << 30;

/// JIT code that was detached from its executable and waits to be dropped (see
/// `JitState::parking_for_detached_code()`).
#[allow(clippy::vec_box, reason = "the code moves over from the JIT entry table in its box")]
pub type DetachedJitCode = Vec<Box<JitCode>>;

/// The function object of an inlined executable, which its materialized frames run.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Trace)]
pub enum InlinedFunction {
    Ecmascript(Gc<EcmascriptFunctionObject>),
    /// A builtin written in JavaScript, whose frames are set up like those of other builtins.
    Builtin(Gc<NativeJavaScriptBackedFunction>),
}

/// A word of the tables of installed code (see `libjs_jit::artifact`), which are in memory that the tables of other
/// code share (see `DataMemory`).
pub type TableWord = Cell<u32>;

/// A site of installed code.
pub type Site<'a> = SiteView<'a, TableWord>;

/// The interpreter state of one frame at a site of installed code.
pub type FrameState<'a> = FrameView<'a, TableWord>;

/// Installed machine code for one executable, with what exits need to rebuild interpreter frames. While JIT code runs
/// frames of its executable, it stays attached to the executable (in its slot of the JIT entry table, where
/// `libjs_jit_exit()` finds it through the frame's executable), even once discarded.
pub struct JitCode {
    exit_count: Cell<u32>,
    /// The frames of the executable running in the interpreter after the code exited into them or was installed
    /// in them, and how many more tier-up checks each may make at back edges from where it reaches no on-stack
    /// replacement entry before the code is discarded, by frame id (see Vm::frame_id_of()). Unlike frame addresses,
    /// ids are never reused by later frames.
    interpreted_frames: RefCell<HashMap<u64, u32>>,
    /// How many frames `interpreted_frames` holds before forget_inactive_interpreted_frames() looks for returned ones.
    interpreted_frame_count_to_forget_at: Cell<usize>,
    memory: ExecutableMemory,
    entry: JitEntry,
    /// The last successful lookup. A generator often resumes at the same yield many times. Like `entry`,
    /// the address stays valid for the lifetime of this code, even when a collection patches the code.
    last_osr_entry: Cell<Option<(u32, JitEntry)>>,
    /// The tables of the code that the runtime reads once the code is installed, which have `layout`.
    tables: DataMemory,
    layout: Layout,
    /// The cells the code compares against or uses. While a frame runs the code, the VM keeps them alive and where
    /// they are. Otherwise the code keeps a realm, a shape or an object alive only while that realm is otherwise alive
    /// (see `realm_of_embedded_cell()`), so that the code of one realm does not keep another realm that went away
    /// alive through the shapes of its objects. The code is dropped once one of them dies (see
    /// `Executable::drop_jit_code_that_lost_embedded_cells()`). The inlined functions of `snapshot_executables` are
    /// held the same way. A collection may move them, and the code is patched once it is over (see `relocate()`).
    embedded_cells: Vec<Gc<CellHeader>>,
    /// The cells the code holds in its instructions and its tables (see `libjs_jit::relocation`), in the order of
    /// `Artifact::embedded_cells()`, which its relocations name them by.
    relocated_cells: Vec<RelocatedCell>,
    /// Cells that belong to an ECMAScript function among the embedded cells, with that function: its environments,
    /// which the code embeds too, and its shared data and executable if the code embeds them. The code keeps such a
    /// cell alive only while the function is alive, as these cells may reach the function's realm, but have no realm
    /// of their own (see `split_function_cells()`).
    function_cells: FunctionCells,
    snapshot_executables: Vec<SnapshotExecutable>,
    /// The slots of the samples the code copies closures of, whose addresses the code holds rather than those of the
    /// samples. A collection rewrites them where they are when a sample moves.
    sample_slots: SampleSlots,
    /// Identifies the code among all code the VM installed, for the dependencies it registers (see
    /// `super::dependencies`).
    id: u64,
    invalidated: Cell<bool>,
    /// See `libjs_jit::code::CompiledCode::site_index_frame_offset`.
    site_index_frame_offset: i32,
    /// See `libjs_jit::code::CompiledCode::register_dump_frame_offset`.
    register_dump_frame_offset: i32,
    /// See `libjs_jit::code::CompiledCode::is_debuggable`.
    is_debuggable: bool,
    /// See `libjs_jit::code::CompiledCode::debug_site_index_frame_offset`.
    debug_site_index_frame_offset: Option<i32>,
    /// The objects the code never allocated that the runtime created for frames running the code while they were
    /// suspended in a call, because code the call ran read them through the legacy `arguments` of a frame of an inlined
    /// call (see `translate::resolve_deferred_arguments()`), or a debugger looked into the frames (see
    /// `translate::copy_suspended_frames()`). Those frames continue in the interpreter with these objects, which only
    /// they use. Exits and leaves forget a frame's objects; a frame an exception unwinds past its compiled code leaves
    /// its objects here until the code detaches. Invalidated code is entered no more, so no other frame that runs it
    /// can come to have the address of one of them.
    materialized_objects: RefCell<Vec<MaterializedObject>>,
    /// What a debugger assigned to variables of frames running the code while it was suspended in a call (see
    /// `translate::assign_in_suspended_frame()`). Those frames continue in the interpreter with these values, and are
    /// forgotten like `materialized_objects`.
    assigned_slots: RefCell<Vec<AssignedSlot>>,
}

/// A cell that JIT code holds (see `JitCode::relocated_cells`).
struct RelocatedCell {
    /// The address of the cell that the code holds now.
    held: Cell<u64>,
    slot: CellSlot,
}

/// Where JIT code keeps a cell it holds, which a collection rewrites when it moves the cell.
#[derive(Clone, Copy)]
enum CellSlot {
    /// An index into `JitCode::embedded_cells`.
    Embedded(u32),
    /// An index into `JitCode::function_cells`, for its cell.
    Function(u32),
}

/// An object created for a frame running JIT code, standing for one that its code never allocated.
struct MaterializedObject {
    frame: *const ExecutionContext,
    origin: ObjectOrigin,
    object: Gc<Object>,
}

/// Which object that code never allocated an object stands for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ObjectOrigin {
    /// The one at this allocation (see `libjs_jit::artifact::ObjectView`).
    Allocation(u32),
    /// The arguments object of the frame that is inside of `depth` inlined calls.
    Arguments { depth: usize },
}

/// A value a debugger assigned to a slot of a suspended frame (see `JitCode::assigned_slots`).
struct AssignedSlot {
    /// The compiled function's frame.
    root: *const ExecutionContext,
    /// How many inlined calls the frame with the slot is inside of, and the index of its executable.
    depth: usize,
    executable: u32,
    slot: u32,
    value: Value,
    /// The role of the slot in the instruction the frame is suspended in, if the instruction writes it.
    written_as: Option<OperandRole>,
}

/// The entry point at `offset` of the code in `memory`.
fn entry_at(memory: &ExecutableMemory, offset: u32) -> JitEntry {
    assert!((offset as usize) < memory.size());
    // SAFETY: The code has an entry point with the JitEntry calling convention at the offset.
    unsafe { core::mem::transmute::<*const u8, JitEntry>(memory.address().add(offset as usize)) }
}

impl JitCode {
    /// Code in `memory` with its entry point at the start, and with `tables`, which have `layout`. `embedded_cells` are
    /// the cells of `Artifact::embedded_cells()`, which no collection moved since the code was compiled.
    pub fn new(
        memory: ExecutableMemory,
        tables: DataMemory,
        layout: Layout,
        embedded_cells: Vec<Gc<CellHeader>>,
        mut snapshot_executables: Vec<SnapshotExecutable>,
        defer_gc: &DeferGc<'_>,
    ) -> Self {
        let entry = entry_at(&memory, 0);
        // NB: Inlining a particular function embeds it. For calls guarded by shared
        //     code, exits recover the actual closure from the frame. Drop samples
        //     that no call needs so the snapshot does not retain their environments.
        for snapshot in &mut snapshot_executables {
            if let Some(InlinedFunction::Ecmascript(function)) = snapshot.function
                && index_of_cell(&embedded_cells, function.upcast()).is_none()
            {
                snapshot.function = None;
            }
        }
        let (embedded_cells, function_cells, relocated_cells) = split_function_cells(embedded_cells, defer_gc);
        Self {
            exit_count: Cell::new(0),
            interpreted_frames: RefCell::new(HashMap::default()),
            interpreted_frame_count_to_forget_at: Cell::new(MIN_INTERPRETED_FRAME_COUNT_TO_FORGET_AT),
            memory,
            entry,
            last_osr_entry: Cell::new(None),
            tables,
            layout,
            embedded_cells,
            relocated_cells,
            function_cells,
            snapshot_executables,
            sample_slots: Vec::new(),
            id: 0,
            invalidated: Cell::new(false),
            site_index_frame_offset: 0,
            register_dump_frame_offset: 0,
            is_debuggable: false,
            debug_site_index_frame_offset: None,
            materialized_objects: RefCell::new(Vec::new()),
            assigned_slots: RefCell::new(Vec::new()),
        }
    }

    /// The cell `cell` of the cells the code embeds, where it is now.
    pub fn embedded_cell(&self, cell: EmbeddedCell) -> Gc<CellHeader> {
        match self.relocated_cells[cell.0 as usize].slot {
            CellSlot::Embedded(index) => self.embedded_cells[index as usize],
            CellSlot::Function(index) => self.function_cells[index as usize].1,
        }
    }

    fn artifact(&self) -> Artifact<'_, TableWord> {
        Artifact::new(self.tables.words(), &self.layout)
    }

    /// Gives the code where its frames keep the index of a site and the register dump the runtime reads.
    pub fn set_frame_offsets(&mut self, site_index_frame_offset: i32, register_dump_frame_offset: i32) {
        self.site_index_frame_offset = site_index_frame_offset;
        self.register_dump_frame_offset = register_dump_frame_offset;
    }

    /// Says that the code was compiled for a debugger, and where its frames keep the index of the site they are
    /// suspended at, if they can be.
    pub fn set_debuggable(&mut self, debug_site_index_frame_offset: Option<i32>) {
        self.is_debuggable = true;
        self.debug_site_index_frame_offset = debug_site_index_frame_offset;
    }

    /// Whether the code was compiled while a debugger was attached, which can then look into its frames and have them
    /// continue in the interpreter.
    pub fn is_debuggable(&self) -> bool {
        self.is_debuggable
    }

    /// The index of the site that the JIT frame at `frame_pointer` is suspended at, if the code has one there.
    pub fn debug_site_index_of_frame(&self, frame_pointer: u64) -> Option<u32> {
        let offset = self.debug_site_index_frame_offset?;
        let address = frame_pointer.wrapping_add_signed(i64::from(offset)) as *const u32;
        // SAFETY: The JIT frame is on the stack, and the code stored the word when it entered the frame.
        let index = unsafe { address.read() };
        (index != libjs_jit::code::NO_SITE).then_some(index)
    }

    pub fn register_dump_frame_offset(&self) -> i32 {
        self.register_dump_frame_offset
    }

    /// The index of the site whose values the runtime reads from the JIT frame at `frame_pointer` (see
    /// `libjs_jit::code::CompiledCode::site_index_frame_offset`).
    pub fn site_index_of_frame(&self, frame_pointer: u64) -> u32 {
        let address = frame_pointer.wrapping_add_signed(i64::from(self.site_index_frame_offset)) as *const u32;
        // SAFETY: The JIT frame is on the stack, suspended in a slow path or call that stored the index there.
        unsafe { address.read() }
    }

    /// Stores `index` as the index of the site whose values the runtime reads from the JIT frame at `frame_pointer`.
    pub fn set_site_index_of_frame(&self, frame_pointer: u64, index: u32) {
        let address = frame_pointer.wrapping_add_signed(i64::from(self.site_index_frame_offset)) as *mut u32;
        // SAFETY: The JIT frame is on the stack, suspended in a call, and the code reads the word only where it
        //         stored it.
        unsafe { address.write(index) }
    }

    /// The object created for `frame` that stands for the one of `origin`, if any.
    pub fn materialized_object(&self, frame: *const ExecutionContext, origin: ObjectOrigin) -> Option<Gc<Object>> {
        self.materialized_objects
            .borrow()
            .iter()
            .find(|materialized| materialized.frame == frame && materialized.origin == origin)
            .map(|materialized| materialized.object)
    }

    /// Whether objects were created for `frame` that the code knows nothing of.
    pub fn has_materialized_objects(&self, frame: *const ExecutionContext) -> bool {
        self.materialized_objects
            .borrow()
            .iter()
            .any(|materialized| materialized.frame == frame)
    }

    pub fn remember_materialized_object(
        &self,
        frame: *const ExecutionContext,
        origin: ObjectOrigin,
        object: Gc<Object>,
    ) {
        self.materialized_objects
            .borrow_mut()
            .push(MaterializedObject { frame, origin, object });
        // NB: The first executable is the one the code is attached to.
        self.snapshot_executable(0).executable.record_jit_code_change();
    }

    /// Forgets what was kept for `frame` while it was suspended, once it continues in the interpreter with it.
    pub fn forget_suspended_frame(&self, frame: *const ExecutionContext) {
        self.assigned_slots
            .borrow_mut()
            .retain(|assigned| assigned.root != frame);
        self.forget_materialized_objects(frame);
    }

    /// Has the frame at `depth` of the compiled function's frame `root`, whose frame state at the site it is suspended
    /// at is `frame_state`, continue with `value` in `slot`.
    pub fn assign_slot(
        &self,
        root: *const ExecutionContext,
        depth: usize,
        frame_state: FrameState<'_>,
        slot: u32,
        value: Value,
    ) {
        let executable = self.snapshot_executable(frame_state.executable()).executable;
        let written_as = role_of_written_slot(executable.bytecode(), frame_state.pc(), slot);
        let mut assigned_slots = self.assigned_slots.borrow_mut();
        assigned_slots.retain(|assigned| (assigned.root, assigned.depth, assigned.slot) != (root, depth, slot));
        assigned_slots.push(AssignedSlot {
            root,
            depth,
            executable: frame_state.executable(),
            slot,
            value,
            written_as,
        });
        drop(assigned_slots);
        // NB: The first executable is the one the code is attached to.
        self.snapshot_executable(0).executable.record_jit_code_change();
    }

    /// Writes the slots that a debugger assigned in the frame at `depth` of the compiled function's frame `root` into
    /// `frame`, which holds what `frame_state` says, unless the instruction that the frame was suspended in wrote them
    /// since, which `destination` says.
    pub(super) fn write_assigned_slots(
        &self,
        root: *const ExecutionContext,
        depth: usize,
        frame_state: FrameState<'_>,
        frame: &ExecutionContext,
        destination: Destination,
    ) {
        for assigned in self.assigned_slots.borrow().iter() {
            let is_overwritten = match destination {
                Destination::Keep => assigned.written_as.is_some(),
                // NB: An instruction that throws writes back the operands that it reads and writes.
                Destination::WriteOldValue => assigned.written_as == Some(OperandRole::InOut),
                Destination::NotWrittenYet => false,
            };
            if assigned.root == root
                && assigned.depth == depth
                && assigned.executable == frame_state.executable()
                && !is_overwritten
            {
                frame.slots()[assigned.slot as usize].set(assigned.value);
            }
        }
    }

    fn forget_materialized_objects(&self, frame: *const ExecutionContext) {
        self.materialized_objects
            .borrow_mut()
            .retain(|materialized| materialized.frame != frame);
    }

    /// Gives the code its id among all code the VM installed.
    pub fn set_id(&mut self, id: u64) {
        self.id = id;
    }

    /// Gives the code the slots of the samples it copies closures of.
    pub fn set_sample_slots(&mut self, sample_slots: SampleSlots, _defer_gc: &DeferGc<'_>) {
        self.sample_slots = sample_slots;
    }

    /// Whether the handler whose `Catch` is at `pc` has no catch entry only because it never caught an exception
    /// before the compile, so that a compile now would give it one.
    pub fn compiled_before_handler_caught(&self, pc: u32) -> bool {
        self.artifact().uncaught_handlers().contains(pc)
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// The embedded cells and the inlined functions, which the code holds only while their realms are alive (see
    /// `JitCode::embedded_cells`), without the cells of functions.
    fn cells_held_by_realm(&self) -> impl Iterator<Item = Gc<CellHeader>> {
        let functions = self
            .snapshot_executables
            .iter()
            .filter_map(|snapshot| snapshot.function)
            .map(|function| match function {
                InlinedFunction::Ecmascript(function) => function.upcast(),
                InlinedFunction::Builtin(function) => function.upcast(),
            });
        self.embedded_cells.iter().copied().chain(functions)
    }

    /// Keeps the embedded cells, the inlined functions and the executables alive and where they are, for code that a
    /// frame runs.
    fn trace_embedded_cells(&self, visitor: &mut Visitor) {
        for cell in self.cells_held_by_realm() {
            visitor.visit(cell);
        }
        for &(_, cell) in &self.function_cells {
            visitor.visit(cell);
        }
        for snapshot in &self.snapshot_executables {
            visitor.visit(snapshot.executable);
        }
    }

    /// Hands the slots of the cells that `trace()` visited without keeping them in place to the collection, which moves
    /// cells, for code that survived it, and so did every cell it holds.
    pub fn record_cell_slots(&self, sweep: &Sweep<'_>) {
        // SAFETY: The code is dropped only once the collection is over (see
        //         `Executable::drop_jit_code_that_lost_embedded_cells()`), and nothing changes the slots meanwhile.
        unsafe {
            for cell in &self.embedded_cells {
                if realm_of_embedded_cell(*cell).is_some() {
                    sweep.record_slot(cell);
                }
            }
            for (function, cell) in &self.function_cells {
                sweep.record_slot(function);
                sweep.record_slot(cell);
            }
            for snapshot in &self.snapshot_executables {
                match &snapshot.function {
                    Some(InlinedFunction::Ecmascript(function)) => sweep.record_slot(function),
                    Some(InlinedFunction::Builtin(function)) => sweep.record_slot(function),
                    None => continue,
                }
                sweep.record_slot(&snapshot.executable);
            }
        }
    }

    /// Patches the code and its tables where they hold cells that a collection moved, once it is over. No frame runs
    /// code whose cells moved: the VM keeps the cells of the code that frames run where they are.
    pub fn relocate(&self, encoding: CellEncoding) {
        let current = |slot: CellSlot| match slot {
            CellSlot::Embedded(index) => self.embedded_cells[index as usize],
            CellSlot::Function(index) => self.function_cells[index as usize].1,
        };
        if self
            .relocated_cells
            .iter()
            .all(|cell| cell.held.get() == current(cell.slot).as_ptr() as u64)
        {
            return;
        }
        let artifact = self.artifact();
        let mut patches = Vec::new();
        for relocation in artifact.relocations() {
            let cell = &self.relocated_cells[relocation.cell as usize];
            let address = current(cell.slot).as_ptr() as u64;
            if cell.held.get() == address {
                continue;
            }
            let size = relocation.kind.size();
            assert!(relocation.offset as usize + size <= self.memory.size());
            let mut bytes = [0; 8];
            // SAFETY: The relocation is within the code, as asserted, which is readable.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    self.memory.address().add(relocation.offset as usize),
                    bytes.as_mut_ptr(),
                    size,
                );
            }
            let bytes = relocation::relocated_bytes(relocation.kind, &bytes, address, encoding);
            patches.push(Patch::new(relocation.offset, &bytes[..size]));
        }
        self.memory.patch(&patches);
        // NB: The tables name the cells they hold by index (see `libjs_jit::code::EmbeddedCell`), so only the code
        //     holds addresses.
        for cell in &self.relocated_cells {
            cell.held.set(current(cell.slot).as_ptr() as u64);
        }
    }

    /// Whether a cell the code embeds or an inlined function died in the collection.
    fn lost_embedded_cell(&self, sweep: &Sweep<'_>) -> bool {
        self.cells_held_by_realm().any(|cell| sweep.is_dead(cell))
            || self.function_cells.iter().any(|&(_, cell)| sweep.is_dead(cell))
            || self
                .snapshot_executables
                .iter()
                .any(|snapshot| sweep.is_dead(snapshot.executable))
    }

    pub fn is_invalidated(&self) -> bool {
        self.invalidated.get()
    }

    /// Makes every frame running the code exit where it relies on what it depends on next (see
    /// `libjs_jit::code::Dependency`), which no longer holds. Only the main thread runs JIT code, which is suspended
    /// in other code while this runs.
    pub fn invalidate(&self) {
        if self.invalidated.replace(true) {
            return;
        }
        // NB: The patches are jumps to the exits of the `AssumeValid` nodes of the code, which are no-ops until then.
        let patches = self.artifact().invalidation_patches().collect::<Vec<Patch>>();
        self.memory.patch(&patches);
    }

    pub fn entry(&self) -> JitEntry {
        self.entry
    }

    /// The entry at `pc` for a frame whose memory holds every value live there: an on-stack replacement entry at a
    /// loop back edge, the resume entry at a continuation of a generator's suspension, or the catch entry after the
    /// `Catch` of an exception handler.
    #[inline]
    pub fn osr_entry(&self, pc: u32) -> Option<JitEntry> {
        if let Some((previous, entry)) = self.last_osr_entry.get()
            && previous == pc
        {
            return Some(entry);
        }
        let entry = entry_at(&self.memory, self.artifact().osr_entry(pc)?);
        self.last_osr_entry.set(Some((pc, entry)));
        Some(entry)
    }

    /// Whether a frame running in the interpreter at the loop back edge `pc` reaches an on-stack replacement entry
    /// without leaving the loop it is in.
    pub fn reaches_osr_entry_from(&self, pc: u32) -> bool {
        self.artifact().osr_loop_back_edges().contains(pc)
    }

    /// Whether a frame running in the interpreter at the loop back edge `pc` may reach an on-stack replacement entry
    /// on a later iteration of a loop it is in.
    pub fn may_reach_osr_entry_from(&self, pc: u32) -> bool {
        self.artifact().osr_outer_loop_back_edges().contains(pc)
    }

    pub fn site(&self, index: u32) -> Site<'_> {
        self.artifact().site(index)
    }

    pub fn snapshot_executable(&self, index: u32) -> &SnapshotExecutable {
        &self.snapshot_executables[index as usize]
    }

    pub fn snapshot_executables(&self) -> &[SnapshotExecutable] {
        &self.snapshot_executables
    }

    /// How often the code exited.
    pub fn exit_count(&self) -> u32 {
        self.exit_count.get()
    }

    /// Counts an exit and returns how many there were.
    pub fn count_exit(&self) -> u32 {
        let count = self.exit_count.get() + 1;
        self.exit_count.set(count);
        count
    }

    /// Notes that `frame`, a frame of the code's executable, runs in the interpreter after the code exited into it or
    /// was installed in it, and may make `checks` tier-up checks at back edges from where it reaches no on-stack
    /// replacement entry before the code is discarded.
    pub fn note_interpreted_frame(&self, vm: &Vm, frame: &ExecutionContext, checks: u32) {
        self.interpreted_frames
            .borrow_mut()
            .insert(vm.frame_id_of(frame), checks);
    }

    /// Forgets frames that returned, so that a long-lived callee's code cannot accumulate the ids of frames
    /// materialized by exits from many different inlined callers. Finding the live frames walks the stack, so it
    /// only happens once the code remembers twice as many frames as were live the last time: unwinding a deep
    /// recursion exits in every frame, and a walk at each exit made that quadratic in the depth.
    pub fn forget_inactive_interpreted_frames(&self, vm: &Vm) {
        let mut frames = self.interpreted_frames.borrow_mut();
        if frames.len() < self.interpreted_frame_count_to_forget_at.get() {
            return;
        }
        let mut live_frames = HashMap::default();
        vm.for_each_live_execution_context(|frame| {
            if let Some(checks) = frames.remove(&frame.frame_id.get()) {
                live_frames.insert(frame.frame_id.get(), checks);
            }
            if frames.is_empty() {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        *frames = live_frames;
        self.interpreted_frame_count_to_forget_at
            .set((frames.len() * 2).max(MIN_INTERPRETED_FRAME_COUNT_TO_FORGET_AT));
    }

    /// Counts a tier-up check of `frame` at a back edge from where it reaches no on-stack replacement entry, and
    /// returns whether the frame made all it may. Other frames that run in the interpreter finish there like before.
    pub fn count_fruitless_loop_check(&self, frame: &ExecutionContext) -> bool {
        let mut frames = self.interpreted_frames.borrow_mut();
        // NB: Frames without an id were never noted.
        let Some(left) = frames.get_mut(&frame.frame_id.get()) else {
            return false;
        };
        *left = left.saturating_sub(1);
        *left == 0
    }
}

/// The index of `cell` in `embedded_cells`, which are in the order of their addresses.
fn index_of_cell(embedded_cells: &[Gc<CellHeader>], cell: Gc<CellHeader>) -> Option<usize> {
    embedded_cells
        .binary_search_by_key(&cell.as_ptr(), |embedded| embedded.as_ptr())
        .ok()
}

/// Cells that belong to ECMAScript functions, each with its function (see `JitCode::function_cells`).
type FunctionCells = Vec<(Gc<CellHeader>, Gc<CellHeader>)>;

/// Splits the cells that belong to an ECMAScript function among `embedded_cells` off them (see
/// `JitCode::function_cells`), returning the other embedded cells, those cells with their functions, and where the code
/// keeps each cell that it embeds, in the order of `embedded_cells`.
fn split_function_cells(
    mut embedded_cells: Vec<Gc<CellHeader>>,
    _defer_gc: &DeferGc<'_>,
) -> (Vec<Gc<CellHeader>>, FunctionCells, Vec<RelocatedCell>) {
    let mut function_cells = Vec::new();
    for function in embedded_cells
        .iter()
        .filter_map(|cell| cell.downcast::<EcmascriptFunctionObject>())
    {
        // NB: Code that embeds an ECMAScript function may also embed the words its frames start with (see
        //     `FunctionFrameFields`), whose environment the code then keeps from moving like the cells it lists.
        let environment = function.environment().map(Gc::upcast);
        let shared_data = function.shared_data();
        let embedded_code = [
            Some(shared_data.upcast::<CellHeader>()),
            shared_data.executable().map(Gc::upcast),
        ]
        .into_iter()
        .flatten()
        .filter(|cell| index_of_cell(&embedded_cells, *cell).is_some());
        for cell in environment.into_iter().chain(embedded_code) {
            function_cells.push((function.upcast(), cell));
        }
    }
    let index = |index: usize| u32::try_from(index).expect("code embeds fewer than 4 G cells");
    let mut function_slots = vec![None; embedded_cells.len()];
    for (position, &(_, cell)) in function_cells.iter().enumerate() {
        // NB: The code may not embed an environment itself.
        if let Some(embedded) = index_of_cell(&embedded_cells, cell) {
            function_slots[embedded].get_or_insert(CellSlot::Function(index(position)));
        }
    }
    let mut function_slots = function_slots.into_iter();
    let mut retained = 0;
    let mut relocated_cells = Vec::with_capacity(embedded_cells.len());
    embedded_cells.retain(|cell| {
        let slot = function_slots
            .next()
            .flatten()
            .unwrap_or(CellSlot::Embedded(index(retained)));
        relocated_cells.push(RelocatedCell {
            held: Cell::new(cell.as_ptr() as u64),
            slot,
        });
        let is_retained = matches!(slot, CellSlot::Embedded(_));
        retained += usize::from(is_retained);
        is_retained
    });
    (embedded_cells, function_cells, relocated_cells)
}

/// The realm of a realm, a shape or an object, which code that embeds the cell keeps alive only while the realm is
/// alive. Other cells, such as executables, strings and environments, belong to no realm, and the code keeps them
/// alive.
fn realm_of_embedded_cell(cell: Gc<CellHeader>) -> Option<Gc<Realm>> {
    if let Some(realm) = cell.downcast::<Realm>() {
        return Some(realm);
    }
    if let Some(shape) = cell.downcast::<Shape>() {
        return Some(shape.realm());
    }
    cell.downcast::<Object>().map(|object| object.shape().realm())
}

// SAFETY: Visits what the code keeps alive. The realms, shapes and objects it embeds and its inlined functions stay
// where they are, and are kept alive only while their realms are. The code is dropped before any of them that died is
// swept (see `JitCode::embedded_cells`).
unsafe impl Trace for JitCode {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // NB: The cells are visited without keeping them in place: the code hands the slots of the ones a realm or a
        //     function holds to the collection once it survived it (see `record_cell_slots()`), and the code is
        //     patched where they moved (see `relocate()`).
        for cell in &self.embedded_cells {
            match realm_of_embedded_cell(*cell) {
                // SAFETY: See above.
                Some(realm) => unsafe { visitor.visit_ephemeron_cell_without_pinning(realm, *cell) },
                // SAFETY: Nothing writes the cells, and only dropping the code frees them, which a sweep callback
                //         defers until the collection is over if it moves cells.
                None => unsafe { visitor.visit_owned(cell) },
            }
        }
        for function in self
            .snapshot_executables
            .iter()
            .filter_map(|snapshot| snapshot.function)
        {
            let function: Gc<CellHeader> = match function {
                InlinedFunction::Ecmascript(function) => function.upcast(),
                InlinedFunction::Builtin(function) => function.upcast(),
            };
            let realm = realm_of_embedded_cell(function).expect("functions are objects");
            // SAFETY: See above.
            unsafe { visitor.visit_ephemeron_cell_without_pinning(realm, function) };
        }
        for &(function, cell) in &self.function_cells {
            // SAFETY: See above.
            unsafe { visitor.visit_ephemeron_cell_without_pinning(function, cell) };
        }
        // SAFETY: Nothing writes the list while a collection traces it.
        for materialized in unsafe { ref_cell_for_trace(&self.materialized_objects) } {
            // SAFETY: Only the main thread changes the list, which runs no code during a collection, and only dropping
            //         the code frees it, which a sweep callback defers until the collection is over if it moves cells.
            unsafe { visitor.visit_owned(&materialized.object) };
        }
        // SAFETY: Nothing writes the list while a collection traces it.
        for assigned in unsafe { ref_cell_for_trace(&self.assigned_slots) } {
            // SAFETY: As for the materialized objects.
            unsafe { visitor.visit_owned_values(core::slice::from_ref(&assigned.value)) };
        }
        // NB: The executables of inlined calls are held like the cells of their functions, and the slots of the ones
        //     that survived are handed to the collection (see `record_cell_slots()`). Code reads the executables
        //     through these slots, or through embedded cells that `relocate()` patches.
        for snapshot in &self.snapshot_executables {
            // SAFETY: See above.
            unsafe {
                match snapshot.function {
                    Some(InlinedFunction::Ecmascript(function)) => {
                        visitor.visit_ephemeron_cell_without_pinning(function, snapshot.executable);
                    }
                    Some(InlinedFunction::Builtin(function)) => {
                        visitor.visit_ephemeron_cell_without_pinning(function, snapshot.executable);
                    }
                    None => visitor.visit_owned(&snapshot.executable),
                }
            }
        }
        for slot in &self.sample_slots {
            // SAFETY: Nothing writes the slots, and only dropping the code frees them, which a sweep callback defers until
            //         the collection is over if it moves cells (see `Executable::drop_jit_code_that_lost_embedded_cells()`).
            unsafe { visitor.visit_owned_values(core::slice::from_ref(&**slot)) };
        }
    }
}

/// A reason to discard JIT code that says nothing about the code.
#[derive(Clone, Copy, PartialEq, Eq)]
enum UncountedDiscard {
    /// The executable idled (see `Executable::flush_idle_jit_code()`).
    IdleFlush,
    /// A cell the code embeds died (see `Executable::drop_jit_code_that_lost_embedded_cells()`).
    LostEmbeddedCell,
    /// A debugger has to see code that the code runs (see `super::debugging`).
    Debugger,
}

impl UncountedDiscard {
    /// What the executable has to run before it is compiled again.
    fn tier_up_budget(self, vm: &Vm) -> i32 {
        match self {
            Self::IdleFlush | Self::LostEmbeddedCell => super::tier_up::initial_tier_up_budget(&vm.jit),
            // NB: The code is as hot as it was.
            Self::Debugger => super::tier_up::recompile_budget(&vm.jit),
        }
    }

    fn coverage_key(self) -> &'static str {
        match self {
            Self::IdleFlush => "flush",
            Self::LostEmbeddedCell => "lost-embedded-cell",
            Self::Debugger => "discard-for-debugger",
        }
    }
}

/// How many shapes a property check already failed with here and in earlier runs of the script.
/// A hint leaves `failed_size` unset until the first installation, regardless of `hinted_size`.
struct ShapeExit {
    pc: u32,
    failed_size: Option<u8>,
    hinted_size: u8,
}

/// The JIT state of an executable that the interpreter and JIT code do not read: they read the fields of its head.
#[derive(Default)]
pub struct ExecutableJitState {
    /// Places where JIT code exited. Recompiles never repeat a speculation of the same kind at the same pc, but for
    /// shapes of a property lookup cache that learned more of them since (see `jit_exit_sites_for_recompile()`).
    exit_sites: RefCell<Vec<(u32, ExitKind)>>,
    /// The property lookup caches that failed a shape check at a site in `exit_sites`.
    shape_exit_cache_sizes: RefCell<Vec<ShapeExit>>,
    /// Places in builtins written in JavaScript where the executable's JIT code exited while running them inlined,
    /// by the builtin's executable. Builtins are inlined into all their callers, so these are kept per caller: what
    /// failed in one caller says nothing about the others.
    builtin_exit_sites: OwnedRefCell<Vec<BuiltinExitSite>>,
    /// How often the executable's code was discarded.
    discard_count: Cell<u32>,
    /// How often in a row the executable's code was discarded without its exits having been at a site the code did not
    /// know of, so that a recompile would learn nothing from them.
    fruitless_discard_count: Cell<u32>,
    /// Whether exits of the executable's code recorded a site it did not know of since its code was last discarded.
    learned_exit_site: Cell<bool>,
    /// Whether the executable is refused once its discarded code is detached, because it was refused while frames
    /// still ran that code (see `refuse_jit_compile_once_detached()`).
    refused_once_detached: Cell<bool>,
    /// How often the executable's code was discarded because a captured variable that it used as a constant was assigned
    /// (see `MAX_ASSIGNED_CAPTURED_BINDINGS`).
    assigned_captured_binding_count: Cell<u32>,
    /// Why the discarded code is discarded, if for a reason that says nothing about the code, which does not count as
    /// a discard.
    uncounted_discard: Cell<Option<UncountedDiscard>>,
    /// The bytecode never changes, so snapshots find the loads of captured bindings once.
    pub(crate) captured_binding_loads: OnceCell<Box<[(EnvironmentCoordinate, u32)]>>,
    /// The same, for the imports of a module.
    pub(crate) import_loads: OnceCell<ImportLoads>,
    /// How the executable finds the hint of its function and what it learns for it, unless the "no-hints" option is given (see
    /// `jit::hints`).
    pub(crate) hint: OnceCell<Box<super::hints::ExecutableHint>>,
}

// SAFETY: The executables of the builtins are the only cells the state keeps.
libgc_api::trace_fields!(unsafe ExecutableJitState {
    builtin_exit_sites;
    untraced: exit_sites, shape_exit_cache_sizes, discard_count, fruitless_discard_count, learned_exit_site,
    refused_once_detached, assigned_captured_binding_count, uncounted_discard, captured_binding_loads, import_loads, hint
});

/// A place in a builtin where JIT code that inlined it exited.
#[derive(Clone, Copy, PartialEq, Trace)]
pub struct BuiltinExitSite {
    pub builtin: Gc<Executable>,
    pub pc: u32,
    #[gc(untraced)]
    pub kind: ExitKind,
}

/// The imports that an executable reads, each once.
#[derive(Default)]
pub(crate) struct ImportLoads {
    /// The import indices that its GetImport instructions read.
    pub(crate) imports: Vec<u32>,
    /// The import index and the property key index of the GetById instructions that read a property of an import.
    pub(crate) members: Vec<(u32, u32)>,
}

/// After this many exits, JIT code is discarded so that the executable can be recompiled with what the exits taught
/// it.
pub const EXIT_COUNT_BEFORE_DISCARD: u32 = 10;

/// After this many exits, JIT code is discarded even while its replacement is being compiled (see
/// `tier_up::compile_replacement()`): code that exits at every call costs more than the interpreter.
pub const EXIT_COUNT_BEFORE_DISCARD_WHILE_REPLACING: u32 = 2 * EXIT_COUNT_BEFORE_DISCARD;

/// After this many exits, JIT code is compiled again sooner, once a frame runs a loop in the interpreter from where it
/// reaches no on-stack replacement entry of the code (see `tier_up::compile_replacement()`). Code that exits and leaves
/// frames looping in the interpreter costs more than code that exits as often elsewhere.
pub const EXIT_COUNT_BEFORE_REPLACEMENT_FROM_LOOP: u32 = 5;

/// After this many tier-up checks of the frame that JIT code last exited into, at back edges from where it reaches no
/// on-stack replacement entry, the code is discarded even if it exited fewer times: a long call that exited once into
/// a loop that never ran before the compile (like a driver running one loop after another) would otherwise run the
/// rest of the loop in the interpreter.
pub const FRUITLESS_LOOP_CHECKS_AFTER_EXIT: u32 = 8;

/// Like FRUITLESS_LOOP_CHECKS_AFTER_EXIT, for the frame whose tier-up check installed the code. It is higher: a frame
/// that moved on from the loop its compile was for may soon return, and later calls enter the code at its start
/// rather than at a loop nested in others, where the code optimizes less.
pub const FRUITLESS_LOOP_CHECKS_AFTER_INSTALL: u32 = 256;

/// How many frames JIT code remembers running in the interpreter at least before it looks for returned ones to forget.
const MIN_INTERPRETED_FRAME_COUNT_TO_FORGET_AT: usize = 64;

/// An executable whose code was discarded this often in a row without its exits teaching it anything is not compiled
/// again. Discards after exits at sites the code did not know of make progress: each site is recorded once, and
/// recompiles no longer speculate there, so code that keeps reaching new paths (like a dispatcher whose program moves
/// on to new phases) keeps being compiled.
pub const MAX_FRUITLESS_DISCARD_COUNT: u32 = 8;

/// An executable whose code was discarded this often, whatever its exits taught it, is not compiled again either: each
/// recompile compiles the whole executable, so code that keeps reaching new sites would otherwise cost compile time
/// without bound.
pub const MAX_DISCARD_COUNT: u32 = 64;

/// Once this many captured variables were assigned after an executable's code used them as constants, recompiles load
/// all of them that can still be assigned: a program that sets up its variables while a function runs would have it
/// compiled again for each.
const MAX_ASSIGNED_CAPTURED_BINDINGS: u32 = 8;

impl Executable {
    pub fn jit_compile_state(&self) -> CompileState {
        CompileState::from_u8(self.head.jit_compile_state.get())
    }

    pub fn set_jit_compile_state(&self, state: CompileState) {
        self.head.jit_compile_state.set(state as u8);
    }

    /// The executable's slot in the JIT entry table of `vm`, the VM whose heap the executable lives in, and the table,
    /// if it has one.
    fn jit_entry_table_slot<'vm>(&self, vm: &'vm Vm) -> Option<(&'vm JitEntryTable, u32)> {
        let slot = self.head.jit_entry_slot.get();
        if slot & JIT_ENTRY_SLOT_MASK == NO_JIT_ENTRY_SLOT {
            return None;
        }
        let table = vm
            .jit
            .entry_table
            .as_ref()
            .expect("executables only have slots while the JIT is on");
        assert!(
            table.is_owned_by(slot, core::ptr::from_ref(&self.head) as u64),
            "the executable owns its JIT entry slot"
        );
        Some((table, slot))
    }

    /// Gives the executable a slot in the JIT entry table, if the JIT is on. Executables without one are never
    /// compiled.
    pub fn allocate_jit_entry_slot(&self, vm: &Vm) {
        let Some(table) = vm.jit.entry_table.as_ref() else {
            return;
        };
        let slot = table.allocate(core::ptr::from_ref(&self.head) as u64);
        self.head.jit_entry_slot.set(slot);
        if slot == NO_JIT_ENTRY_SLOT {
            super::tier_up::refuse_jit_compile(vm, self, RefusalReason::NoEntrySlot);
        }
    }

    /// Has a collection that moves the executable, which survived it, point the owner of its JIT entry slot at the copy.
    pub fn record_jit_entry_slot_owner(&self, vm: &Vm, sweep: &Sweep<'_>) {
        if let Some((table, slot)) = self.jit_entry_table_slot(vm) {
            table.record_owner_slot(slot, sweep);
        }
    }

    /// Frees the slot of the executable, which died, and drops its JIT code.
    pub fn free_jit_entry_slot(&self, vm: &Vm, sweep: &Sweep<'_>) {
        let Some(table) = vm.jit.entry_table.as_ref() else {
            return;
        };
        let Some(code) = table.free(
            self.head.jit_entry_slot.get(),
            core::ptr::from_ref(&self.head) as u64,
            sweep,
        ) else {
            return;
        };
        drop(code);
    }

    /// Where new frames of the executable enter its installed JIT code, or if it has none, what has the interpreter run
    /// them. `vm` is the VM whose heap the executable lives in.
    ///
    /// OPTIMIZATION: Calls in JIT code go through the same entry, so it is likely in the CPU caches, unlike the JitCode.
    pub fn jit_entry(&self, vm: &Vm) -> JitEntry {
        let (table, slot) = self
            .jit_entry_table_slot(vm)
            .expect("the executable has a JIT entry slot");
        table.entry(slot)
    }

    /// The executable's attached JIT code, if any. `vm` is the VM whose heap the executable lives in.
    pub fn jit_code<'vm>(&self, vm: &'vm Vm) -> Option<&'vm JitCode> {
        let (table, slot) = self.jit_entry_table_slot(vm)?;
        table.code(slot)
    }

    /// Visits the cells the executable's attached JIT code keeps alive.
    pub fn trace_jit_code<'c>(&'c self, visitor: &mut Visitor<'c>) {
        if let Some(code) = self.jit_code(Vm::of_cell(self)) {
            code.trace(visitor);
        }
    }

    /// Keeps the cells that the executable's attached JIT code embeds alive, for an executable that a frame runs in JIT
    /// code (see `JitCode::embedded_cells`).
    pub fn trace_embedded_cells_of_jit_code(&self, vm: &Vm, visitor: &mut Visitor) {
        if let Some(code) = self.jit_code(vm) {
            code.trace_embedded_cells(visitor);
        }
    }

    pub fn jit_exit_sites(&self) -> Vec<(u32, ExitKind)> {
        self.jit_state().exit_sites.borrow().clone()
    }

    /// Notes that an object left a shape that the executable's code relied on objects to keep.
    pub(super) fn note_unstable_shape(&self) {
        self.add_jit_exit_site((0, ExitKind::UnstableShape), None);
    }

    /// Whether code of the executable may rely on objects keeping the shapes that no object left yet (see
    /// `Dependency::StableShape`). What broke that once, like a constructor that is done with its first object only
    /// after code that uses it is compiled, tends to happen again in the next run.
    pub(super) fn may_rely_on_stable_shapes(&self) -> bool {
        !self
            .jit_state()
            .exit_sites
            .borrow()
            .contains(&(0, ExitKind::UnstableShape))
    }

    /// Recompiles skip speculations that already failed. A shape check can try again once its property
    /// lookup cache has grown past both the local failure and any failure remembered from another run
    /// (see `jit_hints::keeps_shape_exit()`).
    pub fn jit_exit_sites_for_recompile(&self) -> Vec<(u32, ExitKind)> {
        let sizes = self.jit_state().shape_exit_cache_sizes.borrow();
        self.jit_exit_sites()
            .into_iter()
            .filter(|&(pc, kind)| {
                if kind != ExitKind::BadShape {
                    return true;
                }
                let Some(exit) = sizes.iter().find(|exit| exit.pc == pc) else {
                    return true;
                };
                self.speculated_property_lookup_cache(pc).is_none_or(|cache| {
                    keeps_shape_exit(exit.failed_size, exit.hinted_size, speculated_cache_size(cache))
                })
            })
            .collect()
    }

    /// The property lookup cache that the instruction at `pc` speculates on (see
    /// `Instruction::property_lookup_cache()`), if it has one.
    fn speculated_property_lookup_cache(&self, pc: u32) -> Option<&PropertyLookupCache> {
        let index = speculated_property_lookup_cache_index(self.bytecode(), pc)?;
        self.property_lookup_caches().get(index as usize)
    }

    /// Notes that a hint gave the executable the exit site `(pc, ExitKind::BadShape)` (see `jit::hints`). The first
    /// code of the executable leaves the speculation there out, whatever the property lookup cache at `pc` learned
    /// before it was compiled, and its install takes the size the cache had then as the size of a failed speculation
    /// (see `measure_hinted_shape_exits()`), so that later code waits for the cache to grow past both sizes.
    pub fn note_hinted_shape_exit(&self, pc: u32, hinted_size: u8) {
        let mut sizes = self.jit_state().shape_exit_cache_sizes.borrow_mut();
        if !sizes.iter().any(|exit| exit.pc == pc) {
            sizes.push(ShapeExit {
                pc,
                failed_size: None,
                hinted_size,
            });
        }
    }

    /// Gives each bad shape exit site from a hint that has no size yet the size of its property lookup cache in
    /// `cache_sizes`, the sizes the caches had when the code that is being installed was compiled.
    fn measure_hinted_shape_exits(&self, cache_sizes: &[u8]) {
        for exit in self.jit_state().shape_exit_cache_sizes.borrow_mut().iter_mut() {
            if exit.failed_size.is_none() {
                exit.failed_size = speculated_property_lookup_cache_index(self.bytecode(), exit.pc)
                    .and_then(|index| cache_sizes.get(index as usize).copied());
            }
        }
    }

    /// Notes that JIT code compiled when the property lookup caches of the executable had `cache_sizes` exited with
    /// `ExitKind::BadShape` at `pc`. Returns the size to remember if the check tried more shapes this time.
    pub fn note_jit_shape_exit(&self, pc: u32, cache_sizes: &[u8]) -> Option<u8> {
        let index = speculated_property_lookup_cache_index(self.bytecode(), pc)?;
        let size = *cache_sizes.get(index as usize)?;
        let mut sizes = self.jit_state().shape_exit_cache_sizes.borrow_mut();
        if let Some(exit) = sizes.iter_mut().find(|exit| exit.pc == pc) {
            if exit.failed_size.is_some_and(|recorded| recorded >= size) {
                return None;
            }
            exit.failed_size = Some(size);
        } else {
            sizes.push(ShapeExit {
                pc,
                failed_size: Some(size),
                hinted_size: 0,
            });
        }
        Some(size)
    }

    pub fn jit_exit_site_count(&self) -> usize {
        self.jit_state().exit_sites.borrow().len()
    }

    /// Records a site where JIT code exited, and returns its index among the sites.
    pub fn add_jit_exit_site(&self, site: (u32, ExitKind), failed_size: Option<u8>) -> usize {
        let mut sites = self.jit_state().exit_sites.borrow_mut();
        let index = match sites.iter().position(|recorded| *recorded == site) {
            Some(index) if failed_size.is_none() => return index,
            Some(index) => index,
            None => {
                sites.push(site);
                sites.len() - 1
            }
        };
        drop(sites);
        super::hints::note_exit_site(self, site, failed_size);
        index
    }

    /// The sites where JIT code exited in inlined builtins (see `add_jit_builtin_exit_site()`), each mapped by `map`,
    /// which must not run code or allocate.
    pub fn map_jit_builtin_exit_sites<T>(&self, mut map: impl FnMut(Gc<Executable>, u32, ExitKind) -> T) -> Vec<T> {
        let sites = self.jit_state().builtin_exit_sites.borrow();
        sites.iter().map(|site| map(site.builtin, site.pc, site.kind)).collect()
    }

    pub fn jit_builtin_exit_site_count(&self) -> usize {
        self.jit_state().builtin_exit_sites.borrow().len()
    }

    /// Records a site where JIT code exited in an inlined builtin, and returns its index among those sites.
    pub fn add_jit_builtin_exit_site(&self, vm: &Vm, site: BuiltinExitSite) -> usize {
        let state = self.jit_state();
        if let Some(index) = state
            .builtin_exit_sites
            .borrow()
            .iter()
            .position(|recorded| *recorded == site)
        {
            return index;
        }
        let mut sites = borrow_owned_mut!(vm, self.jit => builtin_exit_sites);
        sites.push(site);
        sites.len() - 1
    }

    pub fn jit_discard_count(&self) -> u32 {
        self.jit_state().discard_count.get()
    }

    /// Notes that an exit of the executable's installed code was at a site the code did not know of, or that something
    /// else happened that a recompile learns from (see `MAX_FRUITLESS_DISCARD_COUNT`).
    pub fn note_learned_jit_exit_site(&self) {
        self.jit_state().learned_exit_site.set(true);
    }

    /// Notes that the executable's code is discarded because a captured variable it used as a constant was assigned.
    pub fn note_assigned_captured_binding(&self) {
        let count = &self.jit_state().assigned_captured_binding_count;
        count.set(count.get().saturating_add(1));
    }

    /// Whether the executable's code may use captured variables that nothing assigned yet as constants.
    pub fn may_rely_on_unassigned_bindings(&self) -> bool {
        self.jit_state().assigned_captured_binding_count.get() < MAX_ASSIGNED_CAPTURED_BINDINGS
    }

    /// Has the next minor collection visit the executable, which holds the cells of its attached JIT code, for code that
    /// changes which cells these are.
    pub(super) fn record_jit_code_change(&self) {
        // SAFETY: The executable is a live cell of the heap of this thread, as it is borrowed.
        unsafe { libgc_api::member::remember(self) };
    }

    /// Makes new frames of the executable run in its JIT code. Frames of it that run in the interpreter count down
    /// `tier_up_budget` from here, and continue in the code at an on-stack replacement entry once it runs out.
    pub fn install_jit_code(&self, vm: &Vm, code: JitCode, tier_up_budget: i32, defer_gc: &DeferGc<'_>) {
        let (table, slot) = self
            .jit_entry_table_slot(vm)
            .expect("only executables with a JIT entry slot are compiled");
        self.measure_hinted_shape_exits(&code.snapshot_executable(0).property_cache_sizes);
        table.set_entry(slot, Some(code.entry()));
        table.attach_code(slot, code, defer_gc);
        self.set_jit_compile_state(CompileState::Installed);
        self.head.tier_up_budget.set(tier_up_budget);
    }

    /// Stops entering the executable's JIT code and drops it once no live frame of the executable is run by JIT code
    /// anymore (see `detach_discarded_jit_code_if_unused()`). The executable may be compiled again later.
    pub fn discard_jit_code(&self, vm: &Vm) {
        assert_eq!(self.jit_compile_state(), CompileState::Installed);
        let (table, slot) = self.jit_entry_table_slot(vm).expect("the code is attached");
        table.set_entry(slot, None);
        self.set_jit_compile_state(CompileState::Discarding);
        if self.detach_discarded_jit_code_if_unused(vm) {
            return;
        }
        // NB: The interpreter tries again when it next considers compiling the executable.
        self.head.tier_up_budget.set(super::tier_up::recompile_budget(&vm.jit));
    }

    /// Drops the JIT code of an executable that idled long enough (see `bytecode::flushing`), like discard_jit_code()
    /// but without counting a discard: it says nothing about the code. The executable has to get hot again to be
    /// compiled again.
    pub fn flush_idle_jit_code(&self, vm: &Vm) {
        self.discard_jit_code_without_counting(vm, UncountedDiscard::IdleFlush);
    }

    /// Discards the executable's JIT code like discard_jit_code(), without counting a discard, because a debugger has to
    /// see code that it runs.
    pub(super) fn discard_jit_code_for_debugger(&self, vm: &Vm) {
        self.discard_jit_code_without_counting(vm, UncountedDiscard::Debugger);
    }

    /// Discards the executable's JIT code like discard_jit_code(), without counting a discard. The executable has to
    /// get hot again to be compiled again, unless the reason is the debugger.
    fn discard_jit_code_without_counting(&self, vm: &Vm, reason: UncountedDiscard) {
        self.jit_state().uncounted_discard.set(Some(reason));
        self.discard_jit_code(vm);
        if self.jit_compile_state() == CompileState::Discarding {
            self.head.tier_up_budget.set(reason.tier_up_budget(vm));
        }
    }

    /// Drops the JIT code of an executable whose code was discarded if no live frame of the executable is run by JIT
    /// code. Returns whether it did.
    ///
    /// NB: An activation of JIT code runs a frame of the code's executable, which stays live (where the garbage
    ///     collector finds it) and marked as run by JIT code for as long as the activation runs. JIT code saves nothing
    ///     else that refers to its code: exits find their code through the frame's executable, which keeps it attached
    ///     until then.
    pub fn detach_discarded_jit_code_if_unused(&self, vm: &Vm) -> bool {
        assert_eq!(self.jit_compile_state(), CompileState::Discarding);
        let head = core::ptr::from_ref(&self.head);
        let mut may_run = false;
        vm.for_each_live_execution_context(|frame| {
            may_run = frame.runs_jit_code.get()
                && frame
                    .executable
                    .get()
                    .is_some_and(|executable| core::ptr::eq(executable.as_ptr(), head));
            if may_run {
                core::ops::ControlFlow::Break(())
            } else {
                core::ops::ControlFlow::Continue(())
            }
        });
        if may_run {
            return false;
        }
        self.detach_jit_code(vm);
        true
    }

    /// Drops the executable's JIT code if a cell it embeds died in the collection whose sweep callback calls this. No
    /// frame runs such code, as the VM keeps the embedded cells of code that frames run alive, so it is dropped before
    /// the dead cell is swept and its memory reused.
    pub fn drop_jit_code_that_lost_embedded_cells(&self, vm: &Vm, sweep: &Sweep<'_>) {
        let Some(code) = self.jit_code(vm) else {
            return;
        };
        if !code.lost_embedded_cell(sweep) {
            if sweep.moves_cells() {
                code.record_cell_slots(sweep);
                vm.jit.relocate_code_once_collection_is_over(vm);
            }
            return;
        }
        // NB: A collection that moves cells may still rewrite the slots that the code's trace handed it (see
        //     `JitCode::sample_slots`), so the code is only dropped once the collection is over.
        let _deferral = sweep
            .moves_cells()
            .then(|| vm.jit.defer_code_drops_until_collection_is_over(vm));
        match self.jit_compile_state() {
            CompileState::Installed => self.discard_jit_code_without_counting(vm, UncountedDiscard::LostEmbeddedCell),
            CompileState::Discarding => {
                self.detach_discarded_jit_code_if_unused(vm);
            }
            state => unreachable!("only installed or discarded code is attached, not in state {state:?}"),
        }
        assert!(
            self.jit_code(vm).is_none(),
            "no frame runs code that lost an embedded cell"
        );
    }

    /// Makes the executable's frames run in the interpreter for good, like `tier_up::refuse_jit_compile()`, once its
    /// discarded code, which frames still run, is detached.
    pub fn refuse_jit_compile_once_detached(&self) {
        assert_eq!(self.jit_compile_state(), CompileState::Discarding);
        self.jit_state().refused_once_detached.set(true);
    }

    /// Drops the executable's discarded code, which no frame runs anymore.
    fn detach_jit_code(&self, vm: &Vm) {
        let state = self.jit_state();
        let (table, slot) = self.jit_entry_table_slot(vm).expect("the code is attached");
        table.detach_code(slot, vm.jit.parking_for_detached_code());
        if let Some(reason) = state.uncounted_discard.take()
            && !state.refused_once_detached.get()
        {
            vm.jit.count_coverage(reason.coverage_key());
            self.set_state_without_jit_code(vm, reason.tier_up_budget(vm));
            return;
        }
        vm.jit.count_coverage("discard");
        let discard_count = state.discard_count.get() + 1;
        state.discard_count.set(discard_count);
        let learned_exit_site = state.learned_exit_site.replace(false);
        super::hints::note_discard(vm, self, learned_exit_site);
        if vm.jit.options.log_exits {
            ak::warnln!(
                "JIT discard: {}, discard {discard_count}",
                super::describe_executable(self)
            );
        }
        if learned_exit_site {
            state.fruitless_discard_count.set(0);
        } else {
            state
                .fruitless_discard_count
                .set(state.fruitless_discard_count.get() + 1);
        }
        if discard_count >= MAX_DISCARD_COUNT
            || state.fruitless_discard_count.get() >= MAX_FRUITLESS_DISCARD_COUNT
            || state.refused_once_detached.get()
        {
            let reason = if state.refused_once_detached.get() {
                RefusalReason::RefusedWhileDiscarding
            } else {
                RefusalReason::DiscardLimit
            };
            super::tier_up::refuse_jit_compile(vm, self, reason);
            return;
        }
        self.set_state_without_jit_code(vm, super::tier_up::recompile_budget(&vm.jit));
    }

    /// Counts an exit from `code`, which the executable was compiled to, and returns whether the code is installed and
    /// exited too often to stay in use. Code whose replacement is being compiled may exit more often.
    pub(super) fn count_exit_and_check_limit(&self, vm: &Vm, code: &JitCode) -> bool {
        let exit_count = code.count_exit();
        exit_count >= EXIT_COUNT_BEFORE_DISCARD
            && self.jit_compile_state() == CompileState::Installed
            && (exit_count >= EXIT_COUNT_BEFORE_DISCARD_WHILE_REPLACING || !vm.jit.has_compile_job_of(self))
    }

    /// Has the executable, whose JIT code was detached, wait for the code that is compiled to replace it, if any, and
    /// compile again after `tier_up_budget` otherwise.
    fn set_state_without_jit_code(&self, vm: &Vm, tier_up_budget: i32) {
        if vm.jit.has_compile_job_of(self) {
            self.set_jit_compile_state(CompileState::Queued);
            self.head.tier_up_budget.set(super::tier_up::QUEUED_BUDGET);
        } else {
            self.set_jit_compile_state(CompileState::None);
            self.head.tier_up_budget.set(tier_up_budget);
        }
    }
}
