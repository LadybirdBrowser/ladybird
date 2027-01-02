/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The translator from the state of compiled code at one of its sites to the interpreter's state.
//!
//! A site is a point of compiled code with a chain of frame states, innermost first (see
//! `libjs_jit::artifact::SiteView`): an exit, a leave (a slow path that did not continue in compiled code), a slow path or
//! call in an inlined callee that runs in the frames of the inlined calls it is in, or a call in an inlined callee that
//! runs without them. The outermost frame state is the compiled function's own frame; the others are frames of inlined
//! calls, which exist only as values of compiled code until the translator writes them.
//!
//! The translator has four modes, all driven by the site's frame states:
//! - Full writes interpreter frames: the compiled function's frame and the frames of the inlined calls, pushed where
//!   they are not on the interpreter stack yet (`exit()`, `leave()`, `materialize_call_site_frames()`).
//! - Header pushes the frames of the inlined calls with their headers only, for slow paths and calls that take their
//!   operands as values (`publish()`).
//! - Copy writes copies of the compiled function's frame and the frames of the inlined calls that compiled code is
//!   suspended in, for a debugger (`copy_suspended_frames()`).
//! - View describes the frames of the inlined calls of a call site while the call runs, for stack walks
//!   (`call_site_frames()`, `call_site_frame_arguments()`).

use core::ptr::NonNull;

use libgc_api::Trace;
use libjs_abi::register;
use libjs_jit::code::{CALLEE_SLOT, Repr, ResumeMode, SiteKind, ValueLocation, VirtualObjectDescriptorKind};
use libjs_jit::snapshot::CellId;

use super::allocation::{clone_function, sample_in};
use super::code::{
    BuiltinExitSite, CompileState, FRUITLESS_LOOP_CHECKS_AFTER_EXIT, FrameState, InlinedFunction, JitCode,
    ObjectOrigin, Site,
};
use super::{executable_of, frame_of, visit_frames_above};
use crate::bytecode::executable::Executable;
use crate::bytecode::instruction::{OpCode, instruction_length_from_bytes};
use crate::bytecode::instruction_at;
use crate::bytecode::op;
use crate::fast_hash::HashMap;
use crate::gc::defer_gc::{DeferGc, Deferred};
use crate::gc::root::MarkedVec;
use crate::gc::visitor::Visitor;
use crate::interpreter::execution_context::OwnedExecutionContext;
use crate::interpreter::vm::{StackTraceElement, Vm};
use crate::layout::cell::Gc;
use crate::layout::execution_context::ExecutionContext;
use crate::layout::function_object::FunctionObject;
use crate::layout::object::Object;
use crate::layout::shape::Shape;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::{create_mapped_arguments_object, create_unmapped_arguments_object};
use crate::runtime::ecmascript_function_object::as_ecmascript_function_object;

/// What an exit stub saves on the stack before calling `libjs_jit_exit()`: every GPR by hardware encoding, then every
/// FPR (see `libjs_jit::codegen::register_dump_counts()`, which `RegisterDump::assert_layout()` checks against).
#[repr(C)]
pub struct RegisterDump {
    pub gprs: [u64; RegisterDump::GPR_COUNT],
    pub fprs: [u64; RegisterDump::FPR_COUNT],
}

impl RegisterDump {
    #[cfg(target_arch = "x86_64")]
    const GPR_COUNT: usize = 16;
    #[cfg(target_arch = "x86_64")]
    const FPR_COUNT: usize = 16;
    /// rbp.
    #[cfg(target_arch = "x86_64")]
    const FRAME_POINTER: usize = 5;

    #[cfg(target_arch = "aarch64")]
    const GPR_COUNT: usize = 31;
    #[cfg(target_arch = "aarch64")]
    const FPR_COUNT: usize = 32;
    /// x29.
    #[cfg(target_arch = "aarch64")]
    const FRAME_POINTER: usize = 29;

    /// Checks that the dump has room for every register exit stubs save, and the frame pointer where they save it.
    pub(super) fn assert_layout() {
        type MacroAssembler = libjs_jit::asm::MacroAssembler;
        assert_eq!(
            libjs_jit::codegen::register_dump_counts::<MacroAssembler>(),
            (RegisterDump::GPR_COUNT as u32, RegisterDump::FPR_COUNT as u32)
        );
        assert_eq!(
            usize::from(<MacroAssembler as libjs_jit::asm::PortableMacroAssembler>::FRAME_POINTER.0),
            RegisterDump::FRAME_POINTER
        );
    }

    /// The register dump of the JIT frame at `frame_pointer` of `code`, which holds the values of a publication while
    /// its slow path runs (see `libjs_jit::code::CompiledCode::register_dump_frame_offset`).
    fn in_jit_frame(code: &JitCode, frame_pointer: u64) -> RegisterDump {
        let address = frame_pointer.wrapping_add_signed(i64::from(code.register_dump_frame_offset())) as *const Self;
        // SAFETY: The JIT frame is on the stack, suspended in the slow path the publication was for.
        unsafe { address.read() }
    }

    /// A dump for reading the values of a call site from the stack slots of the JIT frame at `frame_pointer`, which is
    /// all a call site's values are in while the call runs.
    fn of_stack_slots(frame_pointer: u64) -> RegisterDump {
        let mut gprs = [0; RegisterDump::GPR_COUNT];
        gprs[RegisterDump::FRAME_POINTER] = frame_pointer;
        RegisterDump {
            gprs,
            fprs: [0; RegisterDump::FPR_COUNT],
        }
    }
}

/// Reads a value that is not an object the code never created, with the compiled function's frame at `root`.
fn read_location(
    vm: &Vm,
    code: &JitCode,
    location: ValueLocation,
    dump: &RegisterDump,
    root: NonNull<ExecutionContext>,
) -> Value {
    let (bits, repr) = match location {
        ValueLocation::Constant(bits) => return Value::from_bits(bits),
        ValueLocation::Cell { cell, tag } => {
            assert_ne!(tag, 0, "only virtual closures have cell addresses in frame states");
            let cell = CellId::from_address(code.embedded_cell(cell).as_ptr() as u64);
            return Value::from_bits(super::cell_encoding(vm).value_of(cell, tag));
        }
        // NB: Nothing writes such a slot, so it still holds the value while frames are written.
        ValueLocation::Frame(slot) => return frame_of(root).slots()[slot as usize].get(),
        _ => read_bits(location, dump),
    };
    match repr {
        Repr::Tagged => Value::from_bits(bits),
        Repr::Int32 => Value::from_i32(bits as i32),
        Repr::Float64 => Value::from_f64(f64::from_bits(bits)),
        Repr::Bool => Value::from_bool(bits as u32 != 0),
        Repr::Pointer => unreachable!("only virtual closures have cell addresses in frame states"),
    }
}

/// Reads the cell address at `location`, null or the address of a live cell, which only the environments of a closure
/// the code never created are (see `libjs_jit::code::VirtualObjectDescriptorKind::Closure`).
fn read_cell_address<T>(code: &JitCode, location: ValueLocation, dump: &RegisterDump) -> Option<Gc<T>> {
    // NB: Closures that inlined callees create have the environments of the callee, which the code embeds.
    let bits = match location {
        ValueLocation::Constant(0) => 0,
        ValueLocation::Cell { cell, tag: 0 } => code.embedded_cell(cell).as_ptr() as u64,
        ValueLocation::Constant(_) | ValueLocation::Cell { .. } => unreachable!("environments are cell addresses"),
        _ => {
            let (bits, repr) = read_bits(location, dump);
            assert_eq!(repr, Repr::Pointer);
            bits
        }
    };
    // SAFETY: The code keeps the cell alive until the site, which is where it is read.
    NonNull::new(bits as *mut T).map(|cell| unsafe { Gc::from_non_null(cell) })
}

/// The bits and representation of a value in a register or stack slot.
fn read_bits(location: ValueLocation, dump: &RegisterDump) -> (u64, Repr) {
    match location {
        ValueLocation::Register(encoding, repr) => {
            let bits = if repr == Repr::Float64 {
                dump.fprs[usize::from(encoding)]
            } else {
                dump.gprs[usize::from(encoding)]
            };
            (bits, repr)
        }
        ValueLocation::Stack(offset, repr) => {
            let frame_pointer = dump.gprs[RegisterDump::FRAME_POINTER];
            let address = frame_pointer.wrapping_add_signed(i64::from(offset)) as *const u64;
            // SAFETY: The JIT frame of the site is still on the stack, and the slot holds the value.
            (unsafe { address.read() }, repr)
        }
        ValueLocation::Constant(_) | ValueLocation::Cell { .. } | ValueLocation::Frame(_) => {
            unreachable!("only registers and stack slots hold bits")
        }
        ValueLocation::ArgumentsObject { .. } | ValueLocation::VirtualObject(_) => {
            unreachable!("objects are created by SiteValues")
        }
    }
}

/// The values of a site of `code` for the compiled function's frame `root`, creating the objects the code never
/// allocated once each, so that every slot referring to one holds the same object: the one created for the frame
/// before, if any (see `JitCode::materialized_object()`). Its users defer collections until the frames hold the values.
struct SiteValues<'a> {
    vm: &'a Vm,
    code: &'a JitCode,
    root: NonNull<ExecutionContext>,
    site: Site<'a>,
    dump: &'a RegisterDump,
    created: Deferred<'a, HashMap<u32, Gc<Object>>>,
    /// Whether the objects created are remembered for the frame, for a frame that continues in compiled code until it
    /// leaves it, where the objects must be the same.
    remember: bool,
    /// For frames of inlined calls written while compiled code keeps running: the frame pointer of the JIT frame, for
    /// the markers that argument slots of objects the code never allocated get (see `argument_value()`).
    deferred_arguments: Option<u64>,
}

impl<'a> SiteValues<'a> {
    fn new(
        vm: &'a Vm,
        code: &'a JitCode,
        root: NonNull<ExecutionContext>,
        site: Site<'a>,
        dump: &'a RegisterDump,
        defer_gc: &'a DeferGc<'_>,
    ) -> Self {
        Self {
            vm,
            code,
            root,
            site,
            dump,
            created: defer_gc.cover(HashMap::default()),
            remember: false,
            deferred_arguments: None,
        }
    }

    fn value(&mut self, location: ValueLocation) -> Value {
        let ValueLocation::VirtualObject(index) = location else {
            return read_location(self.vm, self.code, location, self.dump, self.root);
        };
        if let Some(object) = self.created.get(&index) {
            return Value::from_object(*object);
        }
        let description = self.site.object(index);
        let origin = ObjectOrigin::Allocation(description.allocation());
        // NB: An object created for the frame before is the one the frame has, with whatever happened to it since.
        if let Some(object) = self.code.materialized_object(self.root.as_ptr(), origin) {
            self.created.insert(index, object);
            return Value::from_object(object);
        }
        let shape = match description.kind() {
            VirtualObjectDescriptorKind::Object { shape } => shape,
            VirtualObjectDescriptorKind::Closure { sample_slot } => {
                // SAFETY: The code keeps the slots of its samples (see `SampleSlots`).
                let sample_slot = unsafe { &*core::ptr::with_exposed_provenance::<Value>(sample_slot.0 as usize) };
                let closure = clone_function(
                    self.vm,
                    sample_in(sample_slot),
                    read_cell_address(
                        self.code,
                        description.property(0).expect("a closure has environments"),
                        self.dump,
                    ),
                    read_cell_address(
                        self.code,
                        description.property(1).expect("a closure has environments"),
                        self.dump,
                    ),
                )
                .upcast::<Object>();
                self.created.insert(index, closure);
                if self.remember {
                    self.code
                        .remember_materialized_object(self.root.as_ptr(), origin, closure);
                }
                return Value::from_object(closure);
            }
        };
        let shape = self
            .code
            .embedded_cell(shape)
            .downcast::<Shape>()
            .expect("objects the code never created have shapes");
        let object = Object::create_with_premade_shape(self.vm, shape);
        // NB: The object exists before its properties, which may refer to it.
        self.created.insert(index, object);
        if self.remember {
            self.code
                .remember_materialized_object(self.root.as_ptr(), origin, object);
        }
        let property_count = shape.property_count();
        for index in 0..property_count {
            let value = match description.property(index as usize) {
                Some(location) => self.value(location),
                None => Value::UNDEFINED,
            };
            object.initialize_direct(index, value);
        }
        Value::from_object(object)
    }

    /// The arguments object of `frame`, which is inside of `depth` inlined calls and has its arguments, for a frame
    /// state with one that the code never created.
    fn arguments_object(&mut self, frame: &ExecutionContext, depth: usize, mapped: bool) -> Value {
        let origin = ObjectOrigin::Arguments { depth };
        if let Some(object) = self.code.materialized_object(self.root.as_ptr(), origin) {
            return Value::from_object(object);
        }
        let arguments_object = create_arguments_object(self.vm, frame, mapped);
        if self.remember {
            self.code
                .remember_materialized_object(self.root.as_ptr(), origin, arguments_object.as_object());
        }
        arguments_object
    }

    /// The value of the argument slot `slot` at `location` of the frame of `frame_state`, a frame of an inlined call
    /// written while compiled code keeps running: a marker for an object the code never allocated that the legacy
    /// `arguments` of the frame's function shows, which code reading them creates (see `resolve_deferred_arguments()`),
    /// so that nothing creates it while nothing reads it. Compiled code leaves after the calls where they may be read
    /// (see `libjs_jit::ir::Op::AssumeLegacyArgumentsUnread`).
    fn argument_value(&mut self, slot: u32, location: ValueLocation, frame_state: FrameState<'_>) -> Value {
        match (self.deferred_arguments, location) {
            (Some(frame_pointer), ValueLocation::VirtualObject(_))
                if frame_state.legacy_arguments().contains(&slot) =>
            {
                deferred_argument_marker(frame_pointer)
            }
            _ => self.value(location),
        }
    }

    /// The function the frame of `frame_state`, a frame of an inlined call, runs: the closure that was called for
    /// frames of inlined closures, and otherwise the function the code was compiled for.
    fn function(&mut self, code: &JitCode, frame_state: FrameState<'_>) -> InlinedFunction {
        let closure = frame_state.callee().map(|location| self.value(location));
        match closure {
            Some(closure) => InlinedFunction::Ecmascript(
                as_ecmascript_function_object(closure.as_object()).expect("an inlined closure is a function"),
            ),
            None => code
                .snapshot_executable(frame_state.executable())
                .function
                .expect("an inlined executable has a function"),
        }
    }
}

/// The bits of a marker in the argument slot of a frame of an inlined call for an object the code never allocated
/// (see `SiteValues::argument_value()`), with the low half of the JIT frame's frame pointer in the low bits: the empty
/// value with a payload no other empty value has. The garbage collector skips it, and nothing else reads the slot
/// before a leave writes the object there, but code reading the legacy `arguments` of the frame's function.
const DEFERRED_ARGUMENT_MARKER: u64 = Value::EMPTY.0 | (1 << 47);

fn deferred_argument_marker(frame_pointer: u64) -> Value {
    Value::from_bits(DEFERRED_ARGUMENT_MARKER | (frame_pointer & u64::from(u32::MAX)))
}

/// The low half of the frame pointer of the JIT frame that `value` is a marker of an object of (see
/// `DEFERRED_ARGUMENT_MARKER`), if it is one.
fn deferred_argument_frame_pointer(value: Value) -> Option<u32> {
    (value.0 & !u64::from(u32::MAX) == DEFERRED_ARGUMENT_MARKER).then_some(value.0 as u32)
}

/// The slot of the first argument of frames of `executable`.
fn arguments_base_of(executable: &Executable) -> u32 {
    executable.argument_index_base()
}

/// Where `frame_state`, of a frame of `executable`, has the argument `argument`, if it lists it.
fn argument_location(frame_state: FrameState<'_>, executable: &Executable, argument: u32) -> Option<ValueLocation> {
    frame_state.value(arguments_base_of(executable) + argument)
}

/// Whether `code` is the code `compiled_executable` has installed. What discarded code learns counts for no later
/// code.
fn is_installed_code(vm: &Vm, compiled_executable: &Executable, code: &JitCode) -> bool {
    compiled_executable.jit_compile_state() == CompileState::Installed
        && compiled_executable
            .jit_code(vm)
            .is_some_and(|installed| core::ptr::eq(installed, code))
}

/// How the frame of a frame state at a call is linked to the frame of its callee.
#[derive(Clone, Copy)]
struct CallLinkage {
    passed_argument_count: u32,
    return_pc: u32,
    dst: u32,
    is_construct: bool,
    /// Whether the call is the super() of a derived constructor, whose new target is the caller's.
    is_super_call: bool,
}

/// The kind of call an instruction that an inlined call is made for makes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CallKind {
    Call,
    Construct,
    SuperCall,
}

/// The argument count, length and kind of the Call, CallConstruct, CallFieldInitializer or SuperCall* instruction at
/// `pc`, or of the call of a getter a GetById, GetLength or GetByValue instruction or of a setter a PutById instruction
/// makes.
fn call_instruction_shape(executable: &Executable, pc: u32) -> (u32, u32, CallKind) {
    let opcode = executable.bytecode()[pc as usize];
    if opcode == OpCode::GetById as u8 {
        let get = instruction_at::<op::GetById>(executable, pc);
        return (0, get.length(), CallKind::Call);
    }
    if opcode == OpCode::GetLength as u8 {
        let get = instruction_at::<op::GetLength>(executable, pc);
        return (0, get.length(), CallKind::Call);
    }
    if opcode == OpCode::GetByValue as u8 {
        let get = instruction_at::<op::GetByValue>(executable, pc);
        return (0, get.length(), CallKind::Call);
    }
    if opcode == OpCode::PutById as u8 {
        let put = instruction_at::<op::PutById>(executable, pc);
        return (1, put.length(), CallKind::Call);
    }
    if opcode == OpCode::CallConstruct as u8 {
        let call = instruction_at::<op::CallConstruct>(executable, pc);
        return (u32::from(call.argument_count), call.length(), CallKind::Construct);
    }
    if opcode == OpCode::SuperCall as u8 {
        let call = instruction_at::<op::SuperCall>(executable, pc);
        return (u32::from(call.argument_count), call.length(), CallKind::SuperCall);
    }
    if opcode == OpCode::CallFieldInitializer as u8 {
        return (0, op::CallFieldInitializer::LENGTH, CallKind::Call);
    }
    // NB: Frame states at it list how many arguments it passes on.
    if opcode == OpCode::SuperCallWithForwardedArguments as u8 {
        return (0, op::SuperCallWithForwardedArguments::LENGTH, CallKind::SuperCall);
    }
    let call = instruction_at::<op::Call>(executable, pc);
    (u32::from(call.argument_count), call.length(), CallKind::Call)
}

/// The linkage of the frame of `executable` at the call of `frame_state`: its frame continues after the call (or
/// CallConstruct, or the GetById, GetLength or GetByValue of a getter or the PutById of a setter) instruction once the
/// callee returns into its destination.
fn call_linkage(executable: &Executable, frame_state: FrameState<'_>) -> CallLinkage {
    let ResumeMode::ResumeAfter { dst } = frame_state.mode() else {
        unreachable!("frames at calls resume after them");
    };
    let pc = frame_state.pc();
    let (argument_count, length, kind) = call_instruction_shape(executable, pc);
    CallLinkage {
        passed_argument_count: frame_state.passed_argument_count().unwrap_or(argument_count),
        return_pc: pc + length,
        dst,
        is_construct: kind != CallKind::Call,
        is_super_call: kind == CallKind::SuperCall,
    }
}

/// Initializes the registers, locals and constants of a frame like the interpreter's Enter does, except for the
/// `preserved` registers and locals, which hold values already.
fn initialize_frame_preserving(frame: &ExecutionContext, preserved: &[u32]) {
    let executable = executable_of(frame);
    let slots = frame.slots();
    let registers_and_locals_count = executable.registers_and_locals_count() as usize;
    for (index, slot) in slots
        .iter()
        .enumerate()
        .take(registers_and_locals_count)
        .skip(register::RESERVED_REGISTER_COUNT as usize)
    {
        if !preserved.contains(&(index as u32)) {
            slot.set(Value::EMPTY);
        }
    }
    for (slot, constant) in slots[registers_and_locals_count..].iter().zip(executable.constants()) {
        slot.set(*constant);
    }
    frame.frame_initialized.set(true);
}

/// Pushes the frame of an inlined call, linked to the running frame, `caller`, like an interpreter inline call. It
/// leaves the frame uninitialized: only its reserved registers and arguments hold values, which is all the garbage
/// collector visits, and `write_frame_state()` initializes it.
fn push_frame(
    vm: &Vm,
    caller: &ExecutionContext,
    callee: InlinedFunction,
    linkage: CallLinkage,
) -> NonNull<ExecutionContext> {
    // NB: JIT code checks at entry that the interpreter stack has room for every frame it may materialize.
    let frame = match callee {
        InlinedFunction::Ecmascript(callee) => {
            // NB: Inlined functions never need a function environment, so pushing their frame does not allocate (and
            //     cannot collect garbage while values of JIT code are in flight).
            assert!(!callee.function_environment_needed());
            // NB: Constructs of class constructors run in inline frames too, but only calls have an inline call
            //     executable.
            let executable = if linkage.is_construct {
                callee.bytecode_executable().expect("a construct runs an executable")
            } else {
                callee.inline_call_executable()
            };
            // NB: The super() of a derived constructor constructs with the derived constructor's new target, like
            //     the interpreter's SuperCall does.
            let new_target = if linkage.is_super_call {
                Some(caller.new_target.get().as_object())
            } else {
                linkage.is_construct.then(|| callee.upcast())
            };
            vm.push_inline_frame_without_this(
                callee,
                executable,
                &[],
                linkage.passed_argument_count,
                linkage.return_pc,
                linkage.dst,
                new_target,
                linkage.is_construct,
            )
        }
        InlinedFunction::Builtin(callee) => {
            assert!(!linkage.is_construct);
            let executable = callee
                .shared_data()
                .executable()
                .expect("an inlined builtin has an executable");
            vm.push_builtin_inline_frame(
                callee,
                executable,
                &[],
                linkage.passed_argument_count,
                linkage.return_pc,
                linkage.dst,
                Value::EMPTY,
            )
        }
    }
    .expect("JIT code made room for its materialized frames");
    frame_of(frame).register(register::THIS_VALUE).set(Value::EMPTY);
    frame
}

/// Creates the arguments object of a frame like CreateArguments does.
pub(super) fn create_arguments_object(vm: &Vm, frame: &ExecutionContext, mapped: bool) -> Value {
    let passed_arguments = &frame.arguments()[..frame.passed_argument_count.get() as usize];
    if !mapped {
        return Value::from_object(create_unmapped_arguments_object(vm, passed_arguments));
    }
    // NB: Mapped arguments objects belong to functions with simple parameter lists, whose parameters live in the
    //     function environment, which is their variable environment (the lexical one may be a block's by now).
    let function = frame
        .function
        .get()
        .expect("an arguments object is created for a function");
    let ecmascript_function =
        as_ecmascript_function_object(function).expect("only ECMAScript functions have mapped arguments objects");
    Value::from_object(create_mapped_arguments_object(
        vm,
        function,
        ecmascript_function.shared_data(),
        passed_arguments,
        frame.variable_environment().expect("a function runs in an environment"),
    ))
}

/// Whether translation writes the destination of a `ResumeAfter` frame state.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Destination {
    /// The instruction did not continue (it threw, or its callee runs in the interpreter and writes the destination
    /// when it returns), so the destination gets the value it had before the instruction, if the frame state lists it.
    WriteOldValue,
    /// The instruction wrote it.
    Keep,
    /// The instruction still runs, so everything it writes gets the value it had before the instruction.
    NotWrittenYet,
}

/// Writes the values of `frame_state` into `frame`, creating its arguments object once if a value is it, and clears the
/// registers and locals the frame state does not list, which are dead. `depth` is how many inlined calls the frame is
/// inside of.
fn write_frame_state(
    frame: &ExecutionContext,
    frame_state: FrameState<'_>,
    values: &mut SiteValues<'_>,
    destination: Destination,
    depth: usize,
) {
    // NB: The frame holds the slots listed as in it, and the destination of the instruction it resumes after is never
    //     cleared.
    let resume_destination = match frame_state.mode() {
        ResumeMode::ResumeAfter { dst } => Some(dst),
        ResumeMode::ResumeAt => None,
    };
    let kept = resume_destination.filter(|_| destination == Destination::Keep);
    // NB: Compiled code initializes its frame lazily, before anything observes the frame (see
    //     passes/frame_initialization.rs), and pushes the frames of inlined calls for slow paths uninitialized. If a
    //     slow path's outputs were stored in such a frame, `leave()` has initialized it already. So nothing wrote the
    //     registers and locals of a frame that is still uninitialized here, and the ones the frame state lists as held
    //     in the frame hold what the interpreter's Enter put there, not what the frame's memory had before.
    let slots = frame.slots();
    if frame.frame_initialized.get() {
        // NB: Frame states list every live slot, so the others are dead. Clearing them keeps the interpreter from
        //     seeing values the compiled code no longer maintains, and drops references to them. Both lists are in slot
        //     order.
        let registers_and_locals_count = executable_of(frame).registers_and_locals_count();
        let mut held = frame_state.in_frame().iter().peekable();
        let mut written = frame_state.slots().iter().peekable();
        for index in register::RESERVED_REGISTER_COUNT..registers_and_locals_count {
            let is_held = sorted_slots_contain(&mut held, index);
            let is_written = sorted_slots_contain(&mut written, index);
            if !is_held && !is_written && resume_destination != Some(index) {
                slots[index as usize].set(Value::EMPTY);
            }
        }
    } else {
        // NB: This clears all the slots that the loop above would.
        initialize_frame_preserving(frame, kept.as_slice());
    }
    // NB: Every slot holding the arguments object the code never created holds the same object, which is created from
    //     the frame's arguments once they are written: frames of inlined calls get theirs from the frame state too.
    let mut arguments_object_slots = Vec::new();
    let arguments_base = arguments_base_of(&executable_of(frame));
    let mut has_deferred_arguments = false;
    // NB: In code for a debugger, slots that the instruction wrote to the frame are also listed with their old values.
    let may_list_old_values = values.code.is_debuggable() && destination != Destination::NotWrittenYet;
    let mut held = frame_state.in_frame().iter().peekable();
    for (slot, location) in frame_state.values() {
        // NB: The function object of a frame of an inlined closure is in no slot.
        if slot == CALLEE_SLOT || Some(slot) == kept {
            continue;
        }
        if may_list_old_values && sorted_slots_contain(&mut held, slot) {
            continue;
        }
        if let ValueLocation::ArgumentsObject { mapped } = location {
            arguments_object_slots.push((slot, mapped));
            continue;
        }
        let value = if slot >= arguments_base {
            values.argument_value(slot, location, frame_state)
        } else {
            values.value(location)
        };
        has_deferred_arguments |= deferred_argument_frame_pointer(value).is_some();
        slots[slot as usize].set(value);
    }
    // NB: A frame with markers among its arguments does not run in the interpreter before a leave writes it again, and
    //     nothing else reads its arguments object.
    if let Some((_, mapped)) = arguments_object_slots.first().filter(|_| !has_deferred_arguments) {
        let arguments_object = values.arguments_object(frame, depth, *mapped);
        for (slot, _) in &arguments_object_slots {
            slots[*slot as usize].set(arguments_object);
        }
    }
}

/// Makes the `this` value of a frame of an inlined call the one its frame state wrote into its register, which its code
/// reads, and which a construct call returns.
fn sync_this_value(frame: &ExecutionContext) {
    let this_value = frame.register(register::THIS_VALUE).get();
    if this_value != Value::EMPTY {
        frame.this_value.set(this_value);
    }
}

/// Whether the slots, in slot order, contain `slot`, skipping those below it. Called with ascending slots.
fn sorted_slots_contain(slots: &mut core::iter::Peekable<impl Iterator<Item = u32>>, slot: u32) -> bool {
    while slots.next_if(|listed| *listed < slot).is_some() {}
    slots.next_if_eq(&slot).is_some()
}

/// Whether Full translation writes the compiled function's frame too.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CompiledFunctionFrame {
    /// Write its frame state, and its pc if it is at a call.
    Write,
    /// Leave it alone: compiled code keeps running in it.
    Keep,
}

/// Full translation: pushes the frames of the inlined calls of `site` on top of the interpreter stack, above the
/// compiled function's frame `root`, from the outside in, each linked to its caller like an interpreter inline call, and
/// writes their frame states and program counters. Returns the innermost frame.
fn push_site_frames(
    vm: &Vm,
    code: &JitCode,
    root: NonNull<ExecutionContext>,
    values: &mut SiteValues<'_>,
    compiled_function_frame: CompiledFunctionFrame,
    innermost_destination: Destination,
) -> NonNull<ExecutionContext> {
    let site = values.site;
    let frame_count = site.frame_count();
    let mut frame = root;
    let mut linkage = None;
    let mut written_frames = Vec::with_capacity(frame_count);
    for index in (0..frame_count).rev() {
        let depth = frame_count - 1 - index;
        let frame_state = site.frame(index);
        let is_root = index + 1 == frame_count;
        if is_root {
            assert_eq!(frame_state.executable(), 0);
        } else {
            let function = values.function(code, frame_state);
            frame = push_frame(
                vm,
                frame_of(frame),
                function,
                linkage.expect("callers of inlined calls link them"),
            );
        }
        let frame_ref = frame_of(frame);
        if !is_root || compiled_function_frame == CompiledFunctionFrame::Write {
            // NB: Nothing wrote a slot of a frame that was just pushed, so only the compiled function's frame can keep
            //     its destination.
            let destination = if index == 0 && is_root {
                innermost_destination
            } else {
                Destination::WriteOldValue
            };
            write_frame_state(frame_ref, frame_state, values, destination, depth);
            written_frames.push((index, frame));
            frame_ref.program_counter.set(frame_state.pc());
        }
        if !is_root {
            sync_this_value(frame_ref);
        }
        if index != 0 {
            linkage = Some(call_linkage(&executable_of(frame_ref), frame_state));
        }
    }
    // NB: The values of other slots may be in the slots of the compiled function's frame, so this comes last.
    for (index, frame) in written_frames {
        // NB: Only the instruction of the innermost frame completed.
        let destination = if index == 0 {
            innermost_destination
        } else {
            Destination::WriteOldValue
        };
        code.write_assigned_slots(
            root.as_ptr(),
            frame_count - 1 - index,
            site.frame(index),
            frame_of(frame),
            destination,
        );
    }
    frame
}

/// Full translation of an exit: writes the frame state of the exit into the compiled function's frame `root` (boxing
/// unboxed values), pushes the frames of the inlined calls it is in, sets the program counters and records the exit.
/// The interpreter then continues in the innermost frame.
pub(super) fn exit(vm: &Vm, root: NonNull<ExecutionContext>, code: &JitCode, index: u32, dump: &RegisterDump) {
    let site = code.site(index);
    let SiteKind::Exit(kind) = site.kind() else {
        unreachable!("exits are sites of exits");
    };
    // NB: Exits the "stress-exits" option causes teach the executable nothing.
    let is_stress_exit = vm.jit.take_stress_exit();
    // NB: Compiled code publishes its frame lazily, before anything else may see it (see
    //     passes/frame_initialization.rs), so the frame of a direct call may not be the running one yet.
    if vm.running_execution_context() != Some(root) {
        assert_eq!(
            vm.head.running_execution_context.get(),
            frame_of(root).caller_frame.get()
        );
        vm.set_running_frame_in_current_realm(root.as_ptr());
    }
    let compiled_executable = executable_of(frame_of(root));
    assert!(core::ptr::eq(
        compiled_executable.jit_code(vm).expect("the code is attached"),
        code
    ));

    // NB: Nothing may collect the objects created here before the frames hold them.
    let defer_gc = DeferGc::new(vm);
    let mut values = SiteValues::new(vm, code, root, site, dump, &defer_gc);
    let innermost = push_site_frames(
        vm,
        code,
        root,
        &mut values,
        CompiledFunctionFrame::Write,
        Destination::Keep,
    );
    code.forget_suspended_frame(root.as_ptr());
    let frame_state = site.frame(0);
    let frame_ref = frame_of(innermost);
    let executable = executable_of(frame_ref);
    if let ResumeMode::ResumeAfter { .. } = frame_state.mode() {
        // NB: The call already stored its result in its destination slot.
        let bytecode = executable.bytecode();
        let pc = frame_state.pc();
        let length = instruction_length_from_bytes(bytecode[pc as usize], bytecode, pc as usize)
            .expect("the bytecode is valid") as u32;
        frame_ref.program_counter.set(pc + length);
    }

    if vm.jit.options.log_exits {
        // NB: The code is identified by its executable and how often that executable's code was discarded before.
        let stress = if is_stress_exit { " (stress)" } else { "" };
        if executable == compiled_executable {
            ak::warnln!(
                "JIT exit: {} pc {} {:?}{stress}, code {:p}/{}",
                super::describe_executable(&executable),
                frame_state.pc(),
                kind,
                compiled_executable.as_ptr(),
                compiled_executable.jit_discard_count()
            );
        } else {
            ak::warnln!(
                "JIT exit: {} pc {} {:?}{stress}, inlined into {}, code {:p}/{}",
                super::describe_executable(&executable),
                frame_state.pc(),
                kind,
                super::describe_executable(&compiled_executable),
                compiled_executable.as_ptr(),
                compiled_executable.jit_discard_count()
            );
        }
    }
    if is_stress_exit {
        vm.jit.count_coverage(format_args!("stress-exit.{kind:?}"));
        return;
    }
    // NB: Every frame materialized by an exit runs in the interpreter, including intermediate inlined callers whose
    //     own code may continue them after their callees return.
    let mut frame = innermost;
    loop {
        if let Some(frame_code) = executable_of(frame_of(frame)).jit_code(vm) {
            frame_code.forget_inactive_interpreted_frames(vm);
            frame_code.note_interpreted_frame(vm, frame_of(frame), FRUITLESS_LOOP_CHECKS_AFTER_EXIT);
        }
        if frame == root {
            break;
        }
        frame = NonNull::new(frame_of(frame).caller_frame.get()).expect("materialized frames are linked to the root");
    }
    vm.jit.count_coverage(format_args!("exit.{kind:?}"));
    if site.frame_count() > 1 {
        vm.jit.count_coverage("exit.from-inlined-code");
    }
    // NB: Exits in inlined builtins count for the code they were inlined into only.
    // NB: Invalidated code was discarded, and its recompile sees that what it depended on no longer holds. An interrupt
    //     speculated nothing, and nothing runs after it. A `debugger` statement always exits.
    let snapshot_executable = code.snapshot_executable(frame_state.executable());
    let learned = if matches!(
        kind,
        libjs_jit::code::ExitKind::Invalidated
            | libjs_jit::code::ExitKind::Interrupted
            | libjs_jit::code::ExitKind::DebuggerStatement
    ) {
        false
    } else if matches!(snapshot_executable.function, Some(InlinedFunction::Builtin(_))) {
        let index = compiled_executable.add_jit_builtin_exit_site(
            vm,
            BuiltinExitSite {
                builtin: executable,
                pc: frame_state.pc(),
                kind,
            },
        );
        index >= code.snapshot_executable(0).known_builtin_exit_sites
    } else {
        // NB: Sites in inlined callees are their executables', but the compiled code learns from them too.
        let failed_size = if kind == libjs_jit::code::ExitKind::BadShape {
            executable.note_jit_shape_exit(frame_state.pc(), &snapshot_executable.property_cache_sizes)
        } else {
            None
        };
        let index = executable.add_jit_exit_site((frame_state.pc(), kind), failed_size);
        index >= snapshot_executable.known_exit_sites || failed_size.is_some()
    };
    if learned && is_installed_code(vm, &compiled_executable, code) {
        compiled_executable.note_learned_jit_exit_site();
    }

    if matches!(
        kind,
        libjs_jit::code::ExitKind::Interrupted | libjs_jit::code::ExitKind::DebuggerStatement
    ) {
        return;
    }
    if compiled_executable.count_exit_and_check_limit(vm, code) {
        compiled_executable.discard_jit_code(vm);
    }
}

/// Full translation of a leave, which is no exit: compiled code wrote only the slots its slow path reads before calling
/// it, and the slow path did not continue in compiled code. Writes the frame state of the leave into the compiled
/// function's frame `root`, and into the frames compiled code pushed for a slow path in an inlined callee, as far as
/// they are still on the stack: an exception may have unwound inner ones (and maybe the compiled function's, which then
/// needs nothing), and the slow path may have pushed a callee for the interpreter above them. Counts an exception that
/// a handler of an inlined callee caught like an exit.
pub(super) fn leave(vm: &Vm, root: NonNull<ExecutionContext>, code: &JitCode, index: u32, dump: &RegisterDump) {
    let site = code.site(index);
    assert_eq!(site.kind(), SiteKind::Leave);
    // NB: The pushed frames are right above the compiled function's, outermost first.
    let mut frames = Vec::new();
    if visit_frames_above(vm, root, |frame| frames.push(frame)).is_none() {
        code.forget_suspended_frame(root.as_ptr());
        return;
    };
    let frame_count = site.frame_count();
    let pushed = frames.len().min(frame_count - 1);

    // NB: Nothing may collect the objects created here before the frames hold them.
    let defer_gc = DeferGc::new(vm);
    let mut values = SiteValues::new(vm, code, root, site, dump, &defer_gc);
    let mut write = |frame: &ExecutionContext, depth: usize| {
        let frame_state = site.frame(frame_count - 1 - depth);
        let expected = code.snapshot_executable(frame_state.executable()).executable;
        assert!(executable_of(frame) == expected);
        write_frame_state(frame, frame_state, &mut values, Destination::WriteOldValue, depth);
    };
    write(frame_of(root), 0);
    for index in 0..pushed {
        let frame = frames[frames.len() - 1 - index];
        let frame_state = site.frame(frame_count - 2 - index);
        // NB: The slow path ran in the innermost frame. If that is still the running frame, compiled code stored the
        //     outputs there that the frame state lists as in the frame, though the frame is uninitialized.
        if index == frame_count - 2 && index + 1 == frames.len() && !frame_of(frame).frame_initialized.get() {
            let stored_outputs: Vec<u32> = frame_state.in_frame().iter().collect();
            initialize_frame_preserving(frame_of(frame), &stored_outputs);
        }
        write(frame_of(frame), index + 1);
        sync_this_value(frame_of(frame));
    }
    // NB: The values of other slots may be in the slots of the compiled function's frame, so this comes last.
    for depth in 0..=pushed {
        let frame = depth
            .checked_sub(1)
            .map_or(root, |index| frames[frames.len() - 1 - index]);
        let frame_state = site.frame(frame_count - 1 - depth);
        code.write_assigned_slots(
            root.as_ptr(),
            depth,
            frame_state,
            frame_of(frame),
            Destination::WriteOldValue,
        );
    }
    code.forget_suspended_frame(root.as_ptr());

    // NB: A handler of an inlined callee that caught an exception left the callee's frame running at its Catch. The
    //     code was compiled before that handler caught anything. Such catches count like exits, so that the executable
    //     is compiled again once they keep happening, and then calls the callee.
    let handler_of_inlined_callee_caught = pushed == frames.len()
        && frames.first().is_some_and(|running| {
            let running = frame_of(*running);
            executable_of(running).bytecode()[running.program_counter.get() as usize] == OpCode::Catch as u8
        });
    if handler_of_inlined_callee_caught && executable_of(frame_of(root)).count_exit_and_check_limit(vm, code) {
        vm.jit.count_coverage("discard-from-inlined-catch");
        executable_of(frame_of(root)).discard_jit_code(vm);
    }
}

/// Header translation for a slow path or call in an inlined callee, which takes its operands as values (see
/// `SiteKind::Publish`): pushes the frames of the inlined calls it is in on top of the compiled function's frame `root`,
/// from the outside in, uninitialized, with their function, `this`, arguments and program counter. The slow path then
/// runs in the innermost one, which is the running frame.
pub(super) fn publish(vm: &Vm, root: NonNull<ExecutionContext>, code: &JitCode, index: u32, dump: &RegisterDump) {
    let site = code.site(index);
    assert_eq!(site.kind(), SiteKind::Publish);
    assert_eq!(vm.running_execution_context(), Some(root));
    let frame_count = site.frame_count();
    assert!(frame_count >= 2);
    // NB: Nothing may collect the objects created here before the frames hold them.
    let defer_gc = DeferGc::new(vm);
    let mut values = SiteValues::new(vm, code, root, site, dump, &defer_gc);
    // NB: The values of the site stay in the register dump of the JIT frame while the slow path runs.
    values.deferred_arguments = Some(dump.gprs[RegisterDump::FRAME_POINTER]);
    // NB: The compiled function's frame is at the call of the outermost inlined call, which stack walks show.
    let root_frame_state = site.frame(frame_count - 1);
    frame_of(root).program_counter.set(root_frame_state.pc());
    let mut linkage = call_linkage(&executable_of(frame_of(root)), root_frame_state);
    let mut caller = root;
    for index in (0..frame_count - 1).rev() {
        let frame_state = site.frame(index);
        let function = values.function(code, frame_state);
        let frame = push_frame(vm, frame_of(caller), function, linkage);
        caller = frame;
        let frame_ref = frame_of(frame);
        let executable = executable_of(frame_ref);
        let arguments_base = arguments_base_of(&executable);
        let slots = frame_ref.slots();
        for (slot, location) in frame_state.values() {
            if slot == register::THIS_VALUE {
                let this_value = values.value(location);
                slots[slot as usize].set(this_value);
                if this_value != Value::EMPTY {
                    frame_ref.this_value.set(this_value);
                }
            } else if slot != CALLEE_SLOT && slot >= arguments_base {
                slots[slot as usize].set(values.argument_value(slot, location, frame_state));
            }
        }
        frame_ref.program_counter.set(frame_state.pc());
        if index != 0 {
            linkage = call_linkage(&executable, frame_state);
        }
    }
}

/// Full translation of a call site in an inlined callee: materializes the frames of the inlined calls that the call at
/// `site` of the code running `root` is in, outermost first, with the values the site's frame states give them, which
/// are in the JIT frame at `frame_pointer`. With `callee`, the frame of the call's callee, which compiled code put right
/// above the room it left for them, they go into that room and the callee is linked to the innermost one, which then
/// runs the call; otherwise they go on top of the interpreter stack, and the innermost one is the running frame.
/// Returns the innermost one.
pub(super) fn materialize_call_site_frames(
    vm: &Vm,
    root: NonNull<ExecutionContext>,
    index: u32,
    frame_pointer: u64,
    callee: Option<NonNull<ExecutionContext>>,
) -> NonNull<ExecutionContext> {
    let compiled_executable = executable_of(frame_of(root));
    let code = compiled_executable.jit_code(vm).expect("the code is attached");
    let site = code.site(index);
    assert_eq!(site.kind(), SiteKind::Call);
    assert!(site.frame_count() >= 2);

    let stack = vm.interpreter_stack();
    let running = vm.head.running_execution_context.get();
    let top = stack.top.get();
    if let Some(callee) = callee {
        // NB: Compiled code left this room below the callee's frame.
        stack.top.set(
            callee
                .as_ptr()
                .cast::<u8>()
                .wrapping_sub(site.inlined_frame_bytes() as usize),
        );
    }
    vm.set_running_frame_in_current_realm(root.as_ptr());

    // NB: Nothing may collect the objects created here before the frames hold them.
    let defer_gc = DeferGc::new(vm);
    let dump = RegisterDump::of_stack_slots(frame_pointer);
    let mut values = SiteValues::new(vm, code, root, site, &dump, &defer_gc);
    // NB: Compiled code keeps running once the call returns, and the call may read the frames' legacy arguments, which
    //     find their values through the site (see `resolve_deferred_arguments()`).
    values.deferred_arguments = Some(frame_pointer);
    code.set_site_index_of_frame(frame_pointer, index);
    let innermost = push_site_frames(
        vm,
        code,
        root,
        &mut values,
        CompiledFunctionFrame::Keep,
        Destination::WriteOldValue,
    );

    if let Some(callee) = callee {
        assert!(stack.top.get() <= callee.as_ptr().cast());
        let linkage = call_linkage(&executable_of(frame_of(innermost)), site.frame(0));
        let callee_ref = frame_of(callee);
        callee_ref.caller_frame.set(innermost.as_ptr());
        callee_ref.caller_return_pc.set(linkage.return_pc);
        callee_ref.caller_dst_raw.set(linkage.dst);
        // NB: A native callee may be of another realm, and the runtime unwinds its frame next. The current realm
        //     stays that of the call site's frames.
        if callee_ref.executable.get().is_some() {
            vm.set_running_frame_in_current_realm(running);
        } else {
            vm.head.running_execution_context.set(running);
        }
        stack.top.set(top);
    }
    innermost
}

/// A frame of an inlined call that a call at a call site of the code running a frame is in, as stack walks see it while
/// the call runs without it (View translation).
#[derive(Clone, Trace)]
pub struct CallSiteFrame {
    pub function: Gc<FunctionObject>,
    pub executable: Gc<Executable>,
    /// The pc of the call the frame makes.
    #[gc(untraced)]
    pub program_counter: u32,
    /// The index of its frame state in the site.
    #[gc(untraced)]
    pub frame_state: usize,
}

/// The frame pointer of a JIT frame from its low half, which a callee frame of a call at a call site in an inlined
/// callee has as its destination: the JIT frame is on this thread's stack, which is smaller than 4 GiB, above the
/// frames of the runtime asking.
pub fn frame_pointer_from_low_half(low_half: u32) -> u64 {
    let marker = 0u8;
    let stack_pointer = core::ptr::from_ref(&marker) as u64;
    let frame_pointer = (stack_pointer & !u64::from(u32::MAX)) | u64::from(low_half);
    if frame_pointer < stack_pointer {
        frame_pointer + (1 << 32)
    } else {
        frame_pointer
    }
}

/// View translation: the frames of the inlined calls that a call at the call site `index` of the code running `frame`
/// is in, innermost first, while it runs without them, with the JIT frame at `frame_pointer`.
pub fn call_site_frames<'vm>(
    vm: &'vm Vm,
    frame: &ExecutionContext,
    index: u32,
    frame_pointer: u64,
) -> MarkedVec<'vm, CallSiteFrame> {
    let compiled_executable = executable_of(frame);
    let code = compiled_executable
        .jit_code(vm)
        .expect("a frame at a call site in an inlined callee runs its JIT code");
    let site = code.site(index);
    assert_eq!(site.kind(), SiteKind::Call);
    let dump = RegisterDump::of_stack_slots(frame_pointer);
    // NB: The last frame is the compiled function's.
    let inlined_count = site.frame_count() - 1;
    let frames = MarkedVec::with_capacity(vm, inlined_count);
    for (index, frame_state) in site.frames().take(inlined_count).enumerate() {
        let snapshot_executable = code.snapshot_executable(frame_state.executable());
        // NB: Frames of inlined closures run the closure that was called. Walks create no objects, and the closure
        //     never is one the code did not create.
        let closure = frame_state.callee().and_then(|location| match location {
            ValueLocation::Stack(..)
            | ValueLocation::Constant(_)
            | ValueLocation::Cell { .. }
            | ValueLocation::Frame(_) => Some(read_location(vm, code, location, &dump, NonNull::from(frame))),
            _ => None,
        });
        let function = match closure {
            Some(closure) => as_ecmascript_function_object(closure.as_object())
                .expect("an inlined closure is a function")
                .as_function_object_gc(),
            None => match snapshot_executable
                .function
                .expect("an inlined executable has a function")
            {
                InlinedFunction::Ecmascript(function) => function.as_function_object_gc(),
                InlinedFunction::Builtin(function) => function.as_function_object_gc(),
            },
        };
        frames.push(CallSiteFrame {
            function,
            executable: snapshot_executable.executable,
            program_counter: frame_state.pc(),
            frame_state: index,
        });
    }
    frames
}

/// View translation: the passed arguments of the frame of an inlined call that a call at the call site `index` of the
/// code running `frame` is in, the one with the frame state at `frame_state` of the site, while it runs without it,
/// with the JIT frame at `frame_pointer`, for code reading the legacy `arguments` of the frame's function. Objects
/// among them that the code never allocated are created for the frame (see `note_legacy_arguments_read()`).
pub fn call_site_frame_arguments<'d>(
    vm: &Vm,
    frame: &ExecutionContext,
    index: u32,
    frame_pointer: u64,
    frame_state: usize,
    defer_gc: &'d DeferGc<'_>,
) -> Deferred<'d, Vec<Value>> {
    let compiled_executable = executable_of(frame);
    let code = compiled_executable
        .jit_code(vm)
        .expect("a frame at a call site in an inlined callee runs its JIT code");
    let site = code.site(index);
    let caller_frame_state = site.frame(frame_state + 1);
    let caller_executable = code.snapshot_executable(caller_frame_state.executable()).executable;
    let passed_argument_count = call_linkage(&caller_executable, caller_frame_state).passed_argument_count;
    let frame_state = site.frame(frame_state);
    let executable = code.snapshot_executable(frame_state.executable()).executable;
    // NB: The caller keeps collections deferred while it holds the objects created here.
    let dump = RegisterDump::of_stack_slots(frame_pointer);
    let mut values = SiteValues::new(vm, code, NonNull::from(frame), site, &dump, defer_gc);
    values.remember = true;
    let mut reads_objects = false;
    let arguments = defer_gc.cover(
        (0..passed_argument_count)
            .map(|argument| {
                let location = argument_location(frame_state, &executable, argument);
                reads_objects |= matches!(location, Some(ValueLocation::VirtualObject(_)));
                location.map_or(Value::UNDEFINED, |location| values.value(location))
            })
            .collect(),
    );
    if reads_objects {
        note_legacy_arguments_read(vm, frame, code, frame_state);
    }
    arguments
}

/// Replaces the markers among the arguments of `frame` for objects the code never allocated (see
/// `SiteValues::argument_value()`) with the objects, for code reading the legacy `arguments` of the frame's function or
/// the debugger: a frame of an inlined call written while compiled code keeps running has them. The objects are
/// created for the compiled function's frame from the values of the site its JIT frame is suspended at (see
/// `note_legacy_arguments_read()`). Copies of the frame then hold the objects too.
pub fn resolve_deferred_arguments(vm: &Vm, frame: &ExecutionContext) {
    for (argument, slot) in (0..).zip(frame.arguments()) {
        if let Some(low_half) = deferred_argument_frame_pointer(slot.get()) {
            slot.set(deferred_argument(
                vm,
                frame,
                argument,
                frame_pointer_from_low_half(low_half),
            ));
        }
    }
}

/// The object a marker in the argument slot `argument` of `frame` stands for, created for the frame of the compiled
/// function whose JIT frame is at `frame_pointer`.
fn deferred_argument(vm: &Vm, frame: &ExecutionContext, argument: u32, frame_pointer: u64) -> Value {
    // NB: The frames of inlined calls are right above the compiled function's frame, the first below them that JIT
    //     code runs.
    let mut depth = 0;
    let mut root = frame.caller_frame.get();
    loop {
        // SAFETY: A frame's callers outlive it.
        let caller = unsafe { root.as_ref() }.expect("the frames of inlined calls are above the compiled function's");
        if caller.runs_jit_code.get() {
            break;
        }
        depth += 1;
        root = caller.caller_frame.get();
    }
    let root = NonNull::new(root).expect("the compiled function's frame is not null");
    let code = executable_of(frame_of(root))
        .jit_code(vm)
        .expect("a frame suspended in JIT code has it attached");
    let site = code.site(code.site_index_of_frame(frame_pointer));
    let frame_state = site.frame(site.frame_count() - 2 - depth);
    let executable = executable_of(frame);
    assert!(code.snapshot_executable(frame_state.executable()).executable == executable);
    let location =
        argument_location(frame_state, &executable, argument).expect("the frame state lists arguments with markers");
    assert!(matches!(location, ValueLocation::VirtualObject(_)));
    // NB: The objects created here are remembered for the frame, which keeps them alive.
    let defer_gc = DeferGc::new(vm);
    // NB: The values of a publication are in the JIT frame's register dump while its slow path runs; those of a call
    //     site, in stack slots.
    let dump = match site.kind() {
        SiteKind::Publish => RegisterDump::in_jit_frame(code, frame_pointer),
        _ => RegisterDump::of_stack_slots(frame_pointer),
    };
    let mut values = SiteValues::new(vm, code, root, site, &dump, &defer_gc);
    values.remember = true;
    let object = values.value(location);
    note_legacy_arguments_read(vm, frame_of(root), code, frame_state);
    object
}

/// Makes `code`, which runs `root`, leave compiled code after the call `root` is suspended in, whose code read objects
/// the code never allocated through the legacy `arguments` of the function of the frame of `frame_state`: the code is
/// invalidated, so that the frame exits after the call (see `libjs_jit::ir::Op::AssumeLegacyArgumentsUnread`) with the
/// objects created for it, and discarded. Its recompiles allocate the objects at that call (see
/// `ExitKind::LegacyArgumentsRead`).
fn note_legacy_arguments_read(vm: &Vm, root: &ExecutionContext, code: &JitCode, frame_state: FrameState<'_>) {
    let snapshot_executable = code.snapshot_executable(frame_state.executable());
    let executable = snapshot_executable.executable;
    let site = (frame_state.pc(), libjs_jit::code::ExitKind::LegacyArgumentsRead);
    let learned = executable.add_jit_exit_site(site, None) >= snapshot_executable.known_exit_sites;
    let compiled_executable = executable_of(root);
    if learned && is_installed_code(vm, &compiled_executable, code) {
        compiled_executable.note_learned_jit_exit_site();
    }
    if vm.jit.options.log_exits && !code.is_invalidated() {
        ak::warnln!(
            "JIT invalidate: {}, legacy arguments of {} read at pc {}",
            super::describe_executable(&compiled_executable),
            super::describe_executable(&executable),
            frame_state.pc()
        );
    }
    code.invalidate();
    if is_installed_code(vm, &compiled_executable, code) {
        compiled_executable.discard_jit_code(vm);
    }
}

/// A frame that compiled code runs, as a debugger shows it while the code is suspended in other code: a copy, as the
/// values of the frame are in the JIT frame. Compiled code keeps running in the frame.
pub struct SuspendedFrame {
    pub context: OwnedExecutionContext,
    /// The compiled function's frame, and how many inlined calls the frame is inside of there.
    root: NonNull<ExecutionContext>,
    depth: usize,
}

impl SuspendedFrame {
    /// The frame of `element`, which shows no variables. `is_inlined` is whether it is one of an inlined call, whose
    /// execution context is the compiled function's.
    pub fn without_values(element: &StackTraceElement, is_inlined: bool) -> Self {
        let root = frame_of(element.execution_context);
        let context = if is_inlined {
            let context = OwnedExecutionContext::create(register::RESERVED_REGISTER_COUNT, 0, 0);
            context.function.set(element.function);
            context.executable.set(element.executable.map(Executable::head));
            let environment = element
                .function
                .and_then(as_ecmascript_function_object)
                .and_then(|function| function.environment());
            context.lexical_environment.set(environment);
            context
        } else {
            root.copy()
        };
        context.frame_initialized.set(false);
        Self {
            context,
            root: element.execution_context,
            depth: 0,
        }
    }
}

// SAFETY: The stack keeps the compiled function's frame.
unsafe impl Trace for SuspendedFrame {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.context.trace(visitor);
    }
}

/// The code that runs the compiled function's frame `root`, and the site it is suspended at, with the frame pointer of
/// its JIT frame. `None` if the code was not compiled for a debugger.
fn suspended_site<'a>(vm: &'a Vm, root: &ExecutionContext) -> Option<(&'a JitCode, Site<'a>, u64)> {
    let code = executable_of(root)
        .jit_code(vm)
        .expect("a frame suspended in JIT code has it attached");
    let frame_pointer = frame_pointer_from_low_half(root.jit_frame_pointer_low_half.get());
    let site = code.site(code.debug_site_index_of_frame(frame_pointer)?);
    assert_eq!(site.kind(), SiteKind::Suspended);
    Some((code, site, frame_pointer))
}

/// How many of the last frames of `stack_trace`, which ends with a compiled function's frame, copy_suspended_frames()
/// copies. `None` if it has none to copy: the code was not compiled for a debugger, or is not suspended at a site that
/// describes these frames.
pub fn suspended_frame_count(vm: &Vm, stack_trace: &[StackTraceElement]) -> Option<usize> {
    let root = stack_trace.last()?;
    let (code, site, _) = suspended_site(vm, frame_of(root.execution_context))?;
    let frame_count = site.frame_count();
    let frames = &stack_trace[stack_trace.len().checked_sub(frame_count)?..];
    frames
        .iter()
        .zip(site.frames())
        .all(|(frame, frame_state)| {
            frame.executable == Some(code.snapshot_executable(frame_state.executable()).executable)
        })
        .then_some(frame_count)
}

/// Copies the frames of the inlined calls that the code running `root` is suspended in, innermost first, and then the
/// compiled function's frame, for a debugger. `None` if the code was not compiled for a debugger.
pub fn copy_suspended_frames<'d>(
    vm: &Vm,
    root: NonNull<ExecutionContext>,
    defer_gc: &'d DeferGc<'_>,
) -> Option<Deferred<'d, Vec<SuspendedFrame>>> {
    let (code, site, frame_pointer) = suspended_site(vm, frame_of(root))?;
    let mut dump = RegisterDump::in_jit_frame(code, frame_pointer);
    dump.gprs[RegisterDump::FRAME_POINTER] = frame_pointer;
    let mut values = SiteValues::new(vm, code, root, site, &dump, defer_gc);
    values.remember = true;
    let frame_count = site.frame_count();
    let mut frames = defer_gc.cover(Vec::<SuspendedFrame>::with_capacity(frame_count));
    for depth in 0..frame_count {
        let frame_state = site.frame(frame_count - 1 - depth);
        let context = match frames.last() {
            None => frame_of(root).copy(),
            Some(caller) => {
                let caller_frame_state = site.frame(frame_count - depth);
                let linkage = call_linkage(&executable_of(&caller.context), caller_frame_state);
                let function = values.function(code, frame_state);
                new_frame_outside_stack(
                    &caller.context,
                    function,
                    code.snapshot_executable(frame_state.executable()).executable,
                    linkage,
                )
            }
        };
        let destination = Destination::NotWrittenYet;
        write_frame_state(&context, frame_state, &mut values, destination, depth);
        code.write_assigned_slots(root.as_ptr(), depth, frame_state, &context, destination);
        context.program_counter.set(frame_state.pc());
        if depth != 0 {
            sync_this_value(&context);
        }
        frames.push(SuspendedFrame { context, root, depth });
    }
    // NB: The code knows nothing of the objects that were created here, so it leaves once it continues, with them.
    if code.has_materialized_objects(root.as_ptr()) {
        super::debugging::leave_code(vm, executable_of(frame_of(root)));
    }
    frames.reverse();
    Some(frames)
}

/// A frame like those push_frame() pushes, which is not on the interpreter stack.
fn new_frame_outside_stack(
    caller: &ExecutionContext,
    callee: InlinedFunction,
    executable: Gc<Executable>,
    linkage: CallLinkage,
) -> OwnedExecutionContext {
    let (function, formal_parameter_count) = match callee {
        InlinedFunction::Ecmascript(callee) => (callee.as_function_object_gc(), callee.formal_parameter_count()),
        InlinedFunction::Builtin(callee) => (
            callee.as_function_object_gc(),
            callee.shared_data().formal_parameter_count(),
        ),
    };
    let frame = OwnedExecutionContext::create(
        executable.registers_and_locals_count(),
        executable.constant_count(),
        linkage.passed_argument_count.max(formal_parameter_count),
    );
    frame.set_arguments(&[]);
    frame.passed_argument_count.set(linkage.passed_argument_count);
    frame.function.set(Some(function));
    frame.executable.set(Some(Executable::head(executable)));
    match callee {
        InlinedFunction::Ecmascript(callee) => {
            assert!(!callee.function_environment_needed());
            let environment = callee.environment();
            frame.lexical_environment.set(environment);
            frame.variable_environment_in_frame.set(environment);
            if linkage.is_super_call {
                frame.new_target.set(caller.new_target.get());
            } else if linkage.is_construct {
                frame.new_target.set(Value::from_object(callee.upcast::<Object>()));
            }
        }
        InlinedFunction::Builtin(_) => frame.lexical_environment.set(caller.lexical_environment.get()),
    }
    frame
}

/// Assigns `value` to `slot` of `frame`, whose copy has it already, for a debugger: the frame leaves compiled code with
/// it once the code it is suspended in returns.
pub fn assign_in_suspended_frame(vm: &Vm, frame: &SuspendedFrame, slot: u32, value: Value) {
    let root = frame_of(frame.root);
    let Some((code, site, _)) = suspended_site(vm, root) else {
        return;
    };
    let frame_state = site.frame(site.frame_count() - 1 - frame.depth);
    code.assign_slot(frame.root.as_ptr(), frame.depth, frame_state, slot, value);
    super::debugging::leave_code(vm, executable_of(root));
}
