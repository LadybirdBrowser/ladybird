/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Snapshots of executables for compile jobs, captured on the main thread straight from the runtime's structures.
//! A snapshot refers to cells only by address; the cells it captured are kept alive by whoever owns the job.

use core::num::NonZeroU64;
use libjs_abi::Builtin;
use libjs_abi::host_member::HostMember;

use libjs_jit::bytecode::{EnvironmentCoordinate, ExceptionHandler, FrameLayout, InliningCost, OpCode};
use libjs_jit::code::ExitKind;
use libjs_jit::snapshot::FinalBindingSnapshot;
use libjs_jit::snapshot::{
    AccessorFunctionSnapshot, ArgumentShapeSnapshot, CallFeedbackSnapshot, CellId, ClosureTemplateSnapshot,
    CompileOptions, ConstructTarget, DescriptorLiteralSnapshot, DirectCallTarget, EnvironmentTemplateSnapshot,
    ExecutableSnapshot, FeedbackSnapshot, FieldDefinitionSnapshot, FieldInitializersSnapshot, ForwardedCallSnapshot,
    Forwarding, FunctionFrameFields, GlobalCacheSnapshot, GlobalValueSnapshot, GlobalsSnapshot, ImportSnapshot,
    InlinedFunctionSnapshot, InliningLimits, Intrinsic, KeyedFeedbackSnapshot, LexicalEnvironmentTemplateSnapshot,
    List, LiteralPropertySnapshot, ModuleBindingSnapshot, NamespaceExportSnapshot, NativeCallTarget,
    OrdinaryHasInstanceSnapshot, OwnKeysSnapshot, OwnValueSlot, PrimitivePropertySnapshot, PrimitiveReceiver,
    PrivateMethodSnapshot, PropertyCacheEntrySnapshot, PropertyCacheEntryType, PropertyCacheKind,
    PropertyCacheSnapshot, ProxyGetKind, ProxyGetSnapshot, Row, ShapeSnapshot, Snapshot, SnapshotWriter, StressOptions,
    StringIterationSnapshot, SuperBaseSnapshot, SuperConstructTarget, TypedArraySnapshot,
};

use super::allocation::{
    SampleSlots, allocation_infos, closure_template_snapshots, closure_templates, function_environment_template,
    lexical_environment_templates,
};
use super::code::{ImportLoads, InlinedFunction, SnapshotExecutable, speculated_cache_size};
use super::helper_calls::{NATIVE_INTRINSICS, builtin_intrinsic, constructor_intrinsic};
use super::tier_up::CompileTarget;
use crate::bytecode::executable::{
    Executable, PropertyLookupCacheEntryData, PropertyLookupCacheTier, StaticPropertyLookupCacheSite,
};
use crate::bytecode::feedback::{
    CallFeedbackForwarding, CallSite, ExecutableFeedback, call_feedback_flags, keyed_feedback_bits,
};
use crate::bytecode::instruction::instruction_length_from_bytes;
use crate::bytecode::property_access::{keyed_cache_property_value, named_cache_property_value};
use crate::bytecode::{BytecodeOp, instruction_at, op};
use crate::fast_hash::HashMap;
use crate::gc::class::{Extends, GcCell};
use crate::gc::defer_gc::{DeferGc, Deferred};
use crate::gc::root::MarkedVec;
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::environment::DeclarativeEnvironment;
use crate::layout::execution_context::{ScriptOrModule, ScriptOrModuleSlot};
use crate::layout::function_object::{
    DirectGetterFunction, EcmascriptFunctionObject, FunctionObject, NativeFunction, RawNativeFunction,
};
use crate::layout::object::{Object, TYPED_ARRAY_CACHED_DATA_OFFSET_INVALID, TypedArrayBase};
use crate::layout::property_lookup_cache::{GlobalVariableCache, PropertyLookupCache, PropertyLookupCacheEntryType};
use crate::layout::shape::MAX_TRANSITIONS_BEFORE_CONVERTING_TO_DICTIONARY;
use crate::layout::value::Value;
use crate::runtime::bound_function::BoundFunction;
use crate::runtime::class_field_definition::{ClassElementName, ClassFieldInitializer};
use crate::runtime::common_property_names::NAMES;
use crate::runtime::ecmascript_function_object::as_ecmascript_function_object;
use crate::runtime::function_prototype::FunctionPrototype;
use crate::runtime::module_environment::ExportTarget;
use crate::runtime::module_namespace_object::ModuleNamespaceObject;
use crate::runtime::native_javascript_backed_function::NativeJavaScriptBackedFunction;
use crate::runtime::object::{MAX_PLAIN_OBJECT_INLINE_CAPACITY, attributes_for};
use crate::runtime::property_attributes::{Attribute, DEFAULT_ATTRIBUTES, PropertyAttributes};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::proxy_object::ProxyObject;
use crate::runtime::realm::Realm;
use crate::runtime::realm_watchpoints;
use crate::runtime::reflect_object::ReflectObject;
use crate::runtime::shape::{Shape, ShapeKey};
use crate::runtime::shared_function_instance_data::ClosureCount;
use crate::runtime::shared_function_instance_data::ConstructorKind;
use crate::runtime::shared_function_instance_data::FunctionKind;
use crate::runtime::shared_function_instance_data::ThisMode;
use crate::runtime::source_text_module::SourceTextModule;
use crate::runtime::typed_array::typed_array_constructor_kind;
use crate::runtime::value::{inherits_has_instance_from, own_prototype_data_property};

/// Candidates with at most this many bytecode instructions are always inlined, without counting against the inlining
/// budget.
const ALWAYS_INLINED_INSTRUCTION_COUNT: u32 = 10;

/// Constructors of at most this many instructions are inlined into their constructs (see
/// `InliningLimits::max_construct_instructions`).
const MAX_INLINED_CONSTRUCT_INSTRUCTION_COUNT: u32 = 50;

/// A snapshot with the cells it refers to, which must stay alive (and in place) until the job's code is installed or
/// the job is abandoned.
pub struct CapturedSnapshot<'d> {
    pub snapshot: Box<Snapshot>,
    pub cells: Deferred<'d, Vec<Gc<CellHeader>>>,
    pub snapshot_executables: Deferred<'d, Vec<SnapshotExecutable>>,
    /// The slots of the samples of the closure templates, whose samples are among the cells.
    pub sample_slots: Deferred<'d, SampleSlots>,
}

/// An executable of the snapshot.
#[derive(Clone, Copy)]
struct Entry {
    executable: Gc<Executable>,
    /// None for the executable being compiled.
    function: Option<InlinedFunction>,
    realm: Gc<Realm>,
    depth: u32,
}

struct SnapshotBuilder<'vm> {
    vm: &'vm Vm,
    defer_gc: &'vm DeferGc<'vm>,
    /// The snapshot that is being captured.
    snapshot: SnapshotWriter<'vm>,
    cells: Vec<Gc<CellHeader>>,
    entries: Vec<Entry>,
    indices: HashMap<InlinedFunction, u32>,
    /// What the compiled executable runs.
    target: CompileTarget,
    /// See `Executable::may_rely_on_stable_shapes()`.
    may_rely_on_stable_shapes: bool,
    /// See `Executable::may_rely_on_unassigned_bindings()`.
    may_rely_on_unassigned_bindings: bool,
    /// The words the compiled executable's frames start with (see `FunctionFrameFields`).
    compiled_function_fields: FunctionFrameFields,
    /// The closure templates of the compiled executable.
    closure_templates: List<Option<ClosureTemplateSnapshot>>,
    /// The samples of the closure templates of inlined functions, by executable and template index, until the
    /// inlining candidates they are get their indices.
    closure_samples: Vec<(u32, usize, Gc<EcmascriptFunctionObject>)>,
    sample_slots: SampleSlots,
    /// The lexical environment templates of the compiled executable.
    lexical_environment_templates: List<Option<LexicalEnvironmentTemplateSnapshot>>,
    /// The environment templates of the direct calls of the executable whose snapshot is being made.
    environment_templates: Vec<EnvironmentTemplateSnapshot>,
    /// The bound arguments of the call feedback of the executable whose snapshot is being made.
    bound_arguments: Vec<u64>,
    /// For the constructors among the inlining candidates, by index: the shape of the `this` value their inlined
    /// constructs create, whose entries their megamorphic caches describe.
    construct_this_shapes: HashMap<u32, Gc<Shape>>,
    /// For the derived constructors among the inlining candidates, by index: what their super() constructs with in
    /// inlined constructs of them (see `ExecutableSnapshot::super_constructor`).
    super_constructors: HashMap<u32, SuperConstructTarget>,
    /// The kinds of iterators that the GetIterator instructions of the executables in the snapshot got (the
    /// `keyed_feedback_bits::ITERATOR_KINDS_MASK` bits of their keyed feedback, which no other instruction records).
    iterator_kinds: u32,
}

/// Visit just the requested opcode. Both property lookup and call feedback
/// need to recover a constant property name from the instruction.
fn instructions<Op: BytecodeOp + 'static>(executable: &Executable) -> impl Iterator<Item = &Op> {
    let bytes = executable.bytecode();
    let mut pc = 0;
    core::iter::from_fn(move || {
        loop {
            let at = pc;
            let opcode = *bytes.get(at)?;
            pc += instruction_length_from_bytes(opcode, bytes, at).ok()?;
            if opcode == Op::OPCODE {
                return Some(instruction_at::<Op>(executable, u32::try_from(at).ok()?));
            }
        }
    })
}

/// The argument holding the property key for a literal definition or own property test.
fn property_key_index(intrinsic: Intrinsic) -> Option<usize> {
    match intrinsic {
        Intrinsic::ObjectDefineProperty | Intrinsic::ReflectDefineProperty | Intrinsic::ObjectHasOwn => Some(1),
        Intrinsic::ObjectPrototypeHasOwnProperty | Intrinsic::ObjectPrototypePropertyIsEnumerable => Some(0),
        _ => None,
    }
}

fn constant_property_name(executable: &Executable, call: &op::Call, intrinsic: Intrinsic) -> Option<Value> {
    let argument = call.arguments().get(property_key_index(intrinsic)?)?;
    let index = u32::from(argument.0).checked_sub(executable.registers_and_locals_count())?;
    let value = *executable.constants().get(index as usize)?;
    value.is_string().then_some(value)
}

/// How much of the limits on inlining an executable takes, in instructions, like
/// `libjs_jit::bytecode::inlined_instruction_count()`, or something above `limit`.
fn instruction_count(executable: &Executable, limit: u32) -> u32 {
    /// Callees with more bytecode than this for each instruction of the limit are not inlined, whatever they cost, which
    /// spares looking at all instructions of large ones.
    const MAX_BYTES_PER_INSTRUCTION: usize = 64;
    let bytecode = executable.bytecode();
    if bytecode.len() / MAX_BYTES_PER_INSTRUCTION > limit as usize {
        return u32::MAX;
    }
    let mut cost = InliningCost::default();
    let mut offset = 0;
    while offset < bytecode.len() {
        let (Some(opcode), Ok(length)) = (
            OpCode::from_u8(bytecode[offset]),
            instruction_length_from_bytes(bytecode[offset], bytecode, offset),
        ) else {
            break;
        };
        // NB: Definitions of fields with constant values are little more than a store each.
        let defines_constant_field = opcode == OpCode::DefineField && {
            let value = instruction_at::<op::DefineField>(executable, offset as u32).value;
            (executable.registers_and_locals_count()..executable.head.registers_and_locals_and_constants_count.get())
                .contains(&value.0.into())
        };
        offset += length;
        if !defines_constant_field {
            cost.add(opcode);
        }
    }
    let feedback = executable.feedback().map(ExecutableFeedback::arith).unwrap_or_default();
    cost.in_instructions(feedback.iter().map(core::cell::Cell::get))
}

/// The function `target` if JIT code could inline it by its size, but does not yet as it still warms up, which leaves
/// it without feedback.
pub(super) fn small_callee_without_feedback(vm: &Vm, target: Gc<CellHeader>) -> Option<Gc<EcmascriptFunctionObject>> {
    let limit = vm.jit.options.inline_max_size;
    ecmascript_function(Some(target)).filter(|function| {
        function.can_inline_call() && {
            let executable = function.inline_call_executable();
            executable.interpreter_tier() == super::InterpreterTier::WarmingUp
                && instruction_count(&executable, limit) <= limit
        }
    })
}

pub(crate) fn ecmascript_function(cell: Option<Gc<CellHeader>>) -> Option<Gc<EcmascriptFunctionObject>> {
    as_ecmascript_function_object(cell?.downcast::<Object>()?)
}

/// The target of a call site if it is a builtin written in JavaScript that JIT code can inline: a normal function
/// without a function environment of the caller's realm, which already ran.
fn builtin_inlining_candidate(
    target: Option<Gc<CellHeader>>,
    caller_realm: Gc<Realm>,
) -> Option<Gc<NativeJavaScriptBackedFunction>> {
    let builtin = target?.downcast::<NativeJavaScriptBackedFunction>()?;
    let shared_data = builtin.shared_data();
    (shared_data.kind() == FunctionKind::Normal
        && !builtin.function_environment_needed()
        && shared_data.executable().is_some()
        && builtin.realm() == caller_realm)
        .then_some(builtin)
}

/// The intrinsic the compiler knows an object as, if it is one.
fn intrinsic_of(vm: &Vm, cell: Option<Gc<CellHeader>>) -> Option<Intrinsic> {
    // NB: Every intrinsic is a native function, while most of the cells asked about are not.
    let function = cell?.downcast::<NativeFunction>()?;
    if let Some(intrinsic) = constructor_intrinsic(function) {
        return Some(intrinsic);
    }
    if typed_array_constructor_kind(&function).is_some() {
        return Some(Intrinsic::TypedArrayConstructor);
    }
    let function = function.downcast::<RawNativeFunction>()?;
    if let Some(intrinsic) = function.builtin().and_then(builtin_intrinsic) {
        return Some(intrinsic);
    }
    let address = function.native_function(vm)? as usize;
    NATIVE_INTRINSICS
        .iter()
        .find(|(native_function, _)| native_function.is_some_and(|native_function| native_function as usize == address))
        .map(|(_, intrinsic)| *intrinsic)
}

/// The intrinsic the compiler knows an object as in code of `realm`, if it is one. A builtin takes its steps in its own
/// realm, like the errors it throws, which code compiled for another realm would not: the compiler knows one of another
/// realm only as a native callee, which it calls in a native frame of that realm.
fn intrinsic_in_realm(vm: &Vm, cell: Option<Gc<CellHeader>>, realm: Gc<Realm>) -> Option<Intrinsic> {
    if cell?
        .downcast::<RawNativeFunction>()
        .is_some_and(|function| function.realm() != realm)
    {
        return None;
    }
    intrinsic_of(vm, cell)
}

/// The prototypes that primitives get their properties from (see `base_object_for_get_impl()`).
struct PrimitivePrototypes {
    string: Gc<Object>,
    number: Gc<Object>,
    // NB: Realms create these when something first asks for them, and no cache has an entry for their shapes before then.
    boolean: Option<Gc<Object>>,
    symbol: Option<Gc<Object>>,
    bigint: Option<Gc<Object>>,
}

impl PrimitivePrototypes {
    fn of_realm(vm: &Vm, realm: Gc<Realm>) -> Self {
        let intrinsics = realm.intrinsics();
        Self {
            string: realm.string_prototype(vm),
            number: realm.number_prototype(vm),
            boolean: intrinsics.boolean_prototype_if_created(),
            symbol: intrinsics.symbol_prototype_if_created(),
            bigint: intrinsics.bigint_prototype_if_created(),
        }
    }
}

/// The builtin `%ArrayIteratorPrototype%.next` of the realm, if `%ArrayIteratorPrototype%` holds it.
fn array_iterator_next(vm: &Vm, realm: Gc<Realm>) -> Option<Gc<FunctionObject>> {
    let next = realm
        .array_iterator_prototype()
        .get_without_side_effects(vm, &NAMES.next);
    if !next.is_function() {
        return None;
    }
    let next = next.as_function();
    (next.as_native_function().is_some() && next.is_array_prototype_next_builtin()).then_some(next)
}

/// The builtin `next` method of the realm, if `prototype` holds it. The runtime steps iterators whose next method it is
/// without calling it (see `iterator_step_impl()`).
fn builtin_next(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>, builtin: Builtin) -> Option<Gc<FunctionObject>> {
    let next = prototype.get_without_side_effects(vm, &NAMES.next);
    if !next.is_function() {
        return None;
    }
    let next = next.as_function();
    (next.as_native_function().is_some() && next.builtin() == Some(builtin) && next.realm() == Some(realm))
        .then_some(next)
}

/// The object the holder of a prototype chain lookup cache entry has in the property the entry describes, if the entry
/// is still valid and the property holds an object (such as a method).
fn prototype_property_object(entry: &PropertyLookupCacheEntryData) -> Option<Gc<Object>> {
    if entry.entry_type != PropertyLookupCacheEntryType::GetPropertyInPrototypeChain {
        return None;
    }
    let value = prototype_property_value(entry)?;
    value.is_object().then(|| value.as_object())
}

/// Whether the own property an entry reads or writes is writable in the shape of the object, which makes it a data
/// property for as long as the object keeps the shape (see `Object::storage_set()`). Loads of the properties of
/// prototypes always check, as they are guarded by no check of the object they load from.
fn property_holds_data(entry: &PropertyLookupCacheEntryData) -> bool {
    if !matches!(
        entry.entry_type,
        PropertyLookupCacheEntryType::GetOwnProperty | PropertyLookupCacheEntryType::ChangeOwnProperty
    ) {
        return false;
    }
    entry
        .shape
        .and_then(|key| key.shape.attributes_at_offset(entry.property_offset))
        .is_some_and(|attributes| attributes.is_writable())
}

/// The value the prototype of a GetPropertyInPrototypeChain or ChangePropertyInPrototypeChain entry holds in the
/// property, if the entry still applies.
fn prototype_property_value(entry: &PropertyLookupCacheEntryData) -> Option<Value> {
    if !matches!(
        entry.entry_type,
        PropertyLookupCacheEntryType::GetPropertyInPrototypeChain
            | PropertyLookupCacheEntryType::ChangePropertyInPrototypeChain
    ) {
        return None;
    }
    let holder = entry.prototype?;
    // NB: Changing a dictionary prototype in place invalidates its chain too, even when
    //     deleting one property moves another into its slot.
    if !entry.prototype_chain_validity?.is_valid() {
        return None;
    }
    if entry.property_offset >= holder.shape().property_count() {
        return None;
    }
    Some(holder.get_direct(entry.property_offset))
}

/// The function of the accessor an entry calls: for a GetPropertyInPrototypeChain
/// entry, the getter of the accessor its prototype holds in the property, for a ChangePropertyInPrototypeChain entry
/// its setter, and for a GetOwnProperty entry the getter the interpreter last called.
pub(super) fn entry_accessor_function(entry: &PropertyLookupCacheEntryData) -> Option<Gc<FunctionObject>> {
    let (accessor, setter) = match entry.entry_type {
        PropertyLookupCacheEntryType::GetOwnProperty if entry.key == 0 => return entry.getter,
        entry_type => {
            let value = prototype_property_value(entry)?;
            if !value.is_accessor() {
                return None;
            }
            (
                value.as_accessor(),
                entry_type == PropertyLookupCacheEntryType::ChangePropertyInPrototypeChain,
            )
        }
    };
    if setter {
        return accessor.setter_if_made();
    }
    // NB: No cache entry leads to the getter of an accessor with a cached value (see ordinary_get()), since a call
    //     of it would make a new value where the runtime gives the cached one. JIT code calls the getters this
    //     returns, so it does not rely on that rule alone.
    if accessor.cached_value_key().is_some() {
        return None;
    }
    accessor.getter_if_made()
}

/// Whether the property of an entry held an accessor: the accessor the interpreter last called the getter of for a
/// GetOwnProperty entry, or the value its prototype holds in the property for entries of a prototype.
fn entry_holds_accessor(entry: &PropertyLookupCacheEntryData) -> bool {
    match entry.entry_type {
        PropertyLookupCacheEntryType::GetOwnProperty if entry.key == 0 => entry.getter.is_some(),
        _ => prototype_property_value(entry).is_some_and(|value| value.is_accessor()),
    }
}

/// The target of a call site if JIT code can call it directly, building its frame the way the interpreter's call
/// fast path does, and the function environment as libjs_jit_prepare_call_environment() does if it needs one, with
/// whether the site also called other closures of it.
fn direct_call_target(feedback: CallSite<'_>) -> Option<(Gc<EcmascriptFunctionObject>, bool)> {
    let flags = feedback.flags.get();
    let closures = flags & call_feedback_flags::POLYMORPHIC != 0;
    if closures && flags & (call_feedback_flags::OTHER_FUNCTIONS | call_feedback_flags::SAW_NATIVE) != 0 {
        return None;
    }
    let function = ecmascript_function(feedback.target())?;
    function.can_inline_call().then_some((function, closures))
}

/// The target of a call site if it is a native function, which JIT code can call directly in the frame the
/// interpreter's call fast path builds for it, or replace with an intrinsic, and the entry it calls it at, if it has
/// one. Function.prototype.call and apply of `realm`, the realm of the code, forward their calls, which the runtime
/// does for JIT code, and so do Reflect.apply and Reflect.construct of `realm` where they forwarded calls before.
fn native_call_target(
    vm: &Vm,
    feedback: CallSite<'_>,
    realm: Gc<Realm>,
) -> Option<(Gc<NativeFunction>, Option<NonZeroU64>)> {
    if feedback.flags.get() & call_feedback_flags::POLYMORPHIC != 0 {
        return None;
    }
    let target = feedback.target()?;
    // NB: Reflect.apply and Reflect.construct record where they forward calls to functions the runtime calls for JIT
    //     code directly. Their other calls are native calls like any other, and so are all calls of those of other
    //     realms, which the runtime does not forward.
    if feedback.forwarded_target().is_some()
        && let Some(raw) = target.downcast::<RawNativeFunction>()
        && raw.realm() == realm
        && (ReflectObject::is_apply_function(vm, &raw) || ReflectObject::is_construct_function(vm, &raw))
    {
        return None;
    }
    // NB: The site of a construct records its constructs only, which JIT code makes at the construct entry.
    if feedback.flags.get() & call_feedback_flags::SAW_CONSTRUCT != 0 {
        let function = target.downcast::<NativeFunction>()?;
        let entry = function
            .construct_entry()
            .and_then(|pointer| NonZeroU64::new(pointer as usize as u64));
        return Some((function, entry));
    }
    native_function_call_target(vm, target, realm)
}

/// `target` if it is a native function that JIT code of `realm` can call like `native_call_target()` describes, and
/// the entry it calls it at, if it can.
fn native_function_call_target(
    vm: &Vm,
    target: Gc<CellHeader>,
    realm: Gc<Realm>,
) -> Option<(Gc<NativeFunction>, Option<NonZeroU64>)> {
    let function = target.downcast::<NativeFunction>()?;
    let entry = if let Some(raw) = function.downcast::<RawNativeFunction>() {
        // NB: The runtime forwards only the calls of builtins of the code's realm (see call_other_function_from_jit()).
        //     Those of other realms are native calls like any other.
        if raw.realm() == realm
            && (FunctionPrototype::is_call_function(vm, &raw) || FunctionPrototype::is_apply_function(vm, &raw))
        {
            return None;
        }
        raw.native_function(vm)
    } else {
        function.capturing_call_entry()
    };
    let entry = entry.and_then(|pointer| NonZeroU64::new(pointer as usize as u64));
    Some((function, entry))
}

/// The member of a host interface whose native function JIT code would call at `entry`, if the embedder gave the
/// member an entry (see HostMember).
fn host_member_of(vm: &Vm, entry: Option<NonZeroU64>) -> Option<&'static HostMember> {
    vm.host_classes()
        .borrow()
        .host_member(entry?.get() as usize as *const ())
}

/// The words of an ECMAScript function its frames start with, which stay the same for its lifetime.
fn function_frame_fields(function: Gc<EcmascriptFunctionObject>) -> FunctionFrameFields {
    let shared_data = function.shared_data();
    FunctionFrameFields {
        script_or_module: shared_data.script_or_module.word(),
        environment: function.environment().map_or(CellId::NULL, |environment| {
            CellId::from_address(environment.as_ptr() as u64)
        }),
    }
}

/// How many cells the list of the cells a snapshot refers to has room for from the start, which is enough for most.
const TYPICAL_CELL_COUNT: usize = 128;

/// Adds `cell` to `cells`, the cells a snapshot refers to, and returns what the snapshot knows it as.
fn note_cell<T: Extends<CellHeader>>(cells: &mut Vec<Gc<CellHeader>>, cell: Gc<T>) -> CellId {
    cells.push(cell.upcast::<CellHeader>());
    CellId::from_address(cell.as_ptr() as u64)
}

/// Adds the environment of `function`, whose address its FunctionFrameFields hold, to `cells`.
fn note_frame_field_cells(cells: &mut Vec<Gc<CellHeader>>, function: Gc<EcmascriptFunctionObject>) {
    if let Some(environment) = function.environment() {
        note_cell(cells, environment);
    }
}

impl SnapshotBuilder<'_> {
    fn cell<T: Extends<CellHeader>>(&mut self, cell: Gc<T>) -> CellId {
        note_cell(&mut self.cells, cell)
    }

    /// The bits of `value`, whose cell, if it has one, is added to the cells the snapshot refers to.
    fn value_bits(&mut self, value: Value) -> u64 {
        if value.is_cell() {
            note_cell(&mut self.cells, value.as_cell());
        }
        value.0
    }

    /// function_frame_fields() of `function`, whose environment is added to the cells the snapshot refers to.
    fn frame_fields(&mut self, function: Gc<EcmascriptFunctionObject>) -> FunctionFrameFields {
        note_frame_field_cells(&mut self.cells, function);
        function_frame_fields(function)
    }

    /// Adds `rows` to the snapshot as a list.
    fn list<T: Row>(&mut self, rows: impl IntoIterator<IntoIter: ExactSizeIterator<Item = T>>) -> List<T> {
        let list = self.snapshot.begin();
        self.snapshot.extend(rows.into_iter());
        self.snapshot.end(list)
    }

    fn optional_cell<T: Extends<CellHeader>>(&mut self, cell: Option<Gc<T>>) -> Option<CellId> {
        cell.map(|cell| self.cell(cell))
    }

    fn shape(&mut self, shape: Gc<Shape>) -> ShapeSnapshot {
        ShapeSnapshot {
            shape: self.cell(shape),
            property_count: shape.property_count(),
            // NB: Code makes no room inline for more than the largest size class holds.
            property_count_after_additions: shape
                .property_count_after_only_transitions(u32::from(MAX_PLAIN_OBJECT_INLINE_CAPACITY) + 1),
        }
    }

    /// Constructors with different prototypes can share a body. The last receiver at
    /// a megamorphic GetById can belong to another constructor. When inlining, look
    /// up the property on the initial shape in the shared cache.
    ///
    /// The size limit on inlined constructors bounds the search for the property name.
    fn constructor_lookup(
        &self,
        executable: &Executable,
        cache_index: usize,
        shape: Gc<Shape>,
    ) -> Option<PropertyLookupCacheEntryData> {
        let instruction = instructions::<op::GetById>(executable).find(|get| get.cache as usize == cache_index)?;
        let key = executable.get_property_key(&instruction.property);
        self.vm
            .keyed_property_lookup_cache()
            .lookup(shape, key)
            .map(|entry| entry.site_entry(0))
    }

    /// Capture the property lookup cache of `caller`.
    fn property_cache(
        &mut self,
        caller: &Entry,
        cache_index: usize,
        known_shape: Option<Gc<Shape>>,
        primitive_prototypes: &PrimitivePrototypes,
    ) -> PropertyCacheSnapshot {
        let cache = caller.executable.property_lookup_cache(cache_index);
        let kind = match cache.tier() {
            PropertyLookupCacheTier::Empty => PropertyCacheKind::Empty,
            PropertyLookupCacheTier::Monomorphic => PropertyCacheKind::Monomorphic,
            PropertyLookupCacheTier::Polymorphic => PropertyCacheKind::Polymorphic,
            PropertyLookupCacheTier::Megamorphic => PropertyCacheKind::Megamorphic,
        };
        // A primitive uses a property of its prototype. Speculating on the prototype's shape would
        // exit for every primitive, but a monomorphic site may still have a known result.
        if cache.saw_primitive() {
            let primitive_property = if kind == PropertyCacheKind::Monomorphic
                && let Some(entry) = cache.first_entry()
            {
                [
                    (PrimitiveReceiver::String, Some(primitive_prototypes.string)),
                    (PrimitiveReceiver::Number, Some(primitive_prototypes.number)),
                    (PrimitiveReceiver::Boolean, primitive_prototypes.boolean),
                    (PrimitiveReceiver::Symbol, primitive_prototypes.symbol),
                    (PrimitiveReceiver::BigInt, primitive_prototypes.bigint),
                ]
                .into_iter()
                .find_map(|(receiver, prototype)| self.primitive_property(&entry, receiver, prototype?, caller.realm))
            } else {
                None
            };
            return PropertyCacheSnapshot {
                kind,
                megamorphic_for_primitives: kind == PropertyCacheKind::Megamorphic,
                primitive_property,
                ..Default::default()
            };
        }
        let entries = self.snapshot.begin();
        for mut entry in cache.entries() {
            // A megamorphic site retains only its most recent entry. Specialize on a known
            // shape, an accessor or a property addition that can size an allocation.
            let matches_known_shape = entry.shape.is_some_and(|key| Some(key.shape) == known_shape);
            if cache.is_megamorphic() && !matches_known_shape {
                if let Some(shape) = known_shape
                    && let Some(lookup) = self.constructor_lookup(&caller.executable, cache_index, shape)
                {
                    entry = lookup;
                } else if entry.entry_type != PropertyLookupCacheEntryType::AddOwnProperty
                    && !entry_holds_accessor(&entry)
                {
                    continue;
                }
            }
            if let Some(row) = self.property_cache_entry(caller, entry) {
                self.snapshot.push(row);
            }
        }
        PropertyCacheSnapshot {
            kind,
            entries: self.snapshot.end(entries),
            ..Default::default()
        }
    }

    fn property_cache_entry(
        &mut self,
        caller: &Entry,
        entry: PropertyLookupCacheEntryData,
    ) -> Option<PropertyCacheEntrySnapshot> {
        let shape = entry.shape.map(|key| key.shape);
        let entry_type = match entry.entry_type {
            // NB: Only the VM's keyed property lookup cache has entries for missing own properties.
            // NB: proxy_get() reads the entries for proxies.
            PropertyLookupCacheEntryType::Empty
            | PropertyLookupCacheEntryType::MissingOwnProperty
            | PropertyLookupCacheEntryType::GetThroughProxy => return None,
            PropertyLookupCacheEntryType::AddOwnProperty => PropertyCacheEntryType::AddOwnProperty,
            PropertyLookupCacheEntryType::ChangeOwnProperty => PropertyCacheEntryType::ChangeOwnProperty,
            PropertyLookupCacheEntryType::GetOwnProperty => PropertyCacheEntryType::GetOwnProperty,
            PropertyLookupCacheEntryType::ChangePropertyInPrototypeChain => {
                PropertyCacheEntryType::ChangePropertyInPrototypeChain
            }
            PropertyLookupCacheEntryType::GetPropertyInPrototypeChain => {
                PropertyCacheEntryType::GetPropertyInPrototypeChain
            }
            // NB: Like the interpreter, compiled code relies on an entry for a missing property only where the
            //     property is also missing from an unchanged prototype chain, which an entry without a prototype
            //     chain validity can only tell for shapes without a prototype.
            PropertyLookupCacheEntryType::GetMissingProperty
                if entry.prototype_chain_validity.is_none()
                    && shape.is_some_and(|shape| shape.prototype().is_some()) =>
            {
                return None;
            }
            PropertyLookupCacheEntryType::GetMissingProperty => PropertyCacheEntryType::GetMissingProperty,
        };
        let prototype_property = prototype_property_object(&entry);
        let accessor_function = entry_accessor_function(&entry).map(|function| {
            let cell = self.cell(function);
            let direct_call = self.method_direct_call(function.upcast::<Object>());
            AccessorFunctionSnapshot {
                function: cell,
                saw_different_getters: entry.saw_different_getters,
                intrinsic: intrinsic_of(self.vm, Some(Value::from_object(function.upcast::<Object>()).as_cell())),
                inline_executable: self
                    .inline_executable_index(Some(Value::from_object(function.upcast::<Object>()).as_cell()), caller),
                native: self.native_accessor_target(function, cell),
                direct_call: self.snapshot.add_optional(direct_call),
            }
        });
        let prototype_property_direct_call = prototype_property.and_then(|object| self.method_direct_call(object));
        Some(PropertyCacheEntrySnapshot {
            entry_type,
            property_offset: entry.property_offset,
            shape_dictionary_generation: entry.shape.map_or(0, |key| key.dictionary_generation),
            shape_is_dictionary: shape.is_some_and(|shape| shape.is_dictionary()),
            shape_is_stable: self.may_rely_on_stable_shapes && shape.is_some_and(|shape| shape.is_stable()),
            writes_data_property: entry.writes_data_property,
            new_shape: self.optional_cell(entry.new_shape),
            shape: self.optional_cell(shape),
            prototype: self.optional_cell(entry.prototype),
            prototype_chain_validity: self.optional_cell(entry.prototype_chain_validity),
            prototype_chain_valid: entry
                .prototype_chain_validity
                .is_some_and(|validity| validity.is_valid()),
            key: (entry.key != 0).then(|| self.cell(Value::from_bits(entry.key).as_cell())),
            key_value: entry.key,
            prototype_property: self.optional_cell(prototype_property),
            prototype_property_intrinsic: intrinsic_in_realm(
                self.vm,
                prototype_property.map(|object| Value::from_object(object).as_cell()),
                caller.realm,
            ),
            prototype_property_inline_executable: prototype_property
                .and_then(|object| self.inline_executable_index(Some(Value::from_object(object).as_cell()), caller)),
            prototype_property_direct_call: self.snapshot.add_optional(prototype_property_direct_call),
            // NB: Watching a slot allocates, which collects no garbage while the snapshot is taken. Slots
            //     replaced while watched are checked instead, as invalidated code learns nothing, while the
            //     check learns from its exit.
            prototype_property_watchpoint: entry
                .prototype
                .filter(|_| prototype_property.is_some() || accessor_function.is_some())
                .filter(|holder| !holder.shape().was_slot_replaced(entry.property_offset))
                .and_then(|holder| {
                    holder
                        .shape()
                        .watch_slot_for_replacements(self.vm, entry.property_offset)
                })
                .map(|set| self.cell(set)),
            accessor_function,
            property_holds_data: property_holds_data(&entry),
            holds_accessor: entry_holds_accessor(&entry),
        })
    }

    /// How GetMethod found the trap, without running any user code while taking the snapshot.
    fn proxy_trap(
        &self,
        handler: Gc<Object>,
        site: StaticPropertyLookupCacheSite,
        key: &PropertyKey,
    ) -> Option<(Value, PropertyLookupCacheEntryData)> {
        let cache = self.vm.static_property_lookup_cache(site);
        named_cache_property_value(self.vm, handler, key, cache)
    }

    /// A missing trap forwards the read to the target with the proxy as receiver. Only data properties
    /// and missing properties are independent of that receiver.
    fn proxy_get(&mut self, caller: &Entry, cache: &PropertyLookupCache) -> Option<ProxyGetSnapshot> {
        let entry = cache.first_entry()?;
        if entry.entry_type != PropertyLookupCacheEntryType::GetThroughProxy {
            return None;
        }
        let key = caller.executable.property_key(entry.property_offset as usize);
        let proxy = entry.prototype?.downcast::<ProxyObject>()?;
        let (target, handler) = proxy.target_and_handler()?;
        let (trap, handler) = self.proxy_trap(handler, StaticPropertyLookupCacheSite::ProxyGet, &NAMES.get)?;
        let kind = if handler.entry_type == PropertyLookupCacheEntryType::GetMissingProperty {
            let (value, lookup) = keyed_cache_property_value(self.vm, target, key)?;
            if value.is_accessor() {
                return None;
            }
            ProxyGetKind::Forward(self.property_cache_entry(caller, lookup.site_entry(0))?)
        } else {
            if !trap.is_object() || !key.is_string() {
                return None;
            }
            let trap = self.method_direct_call(trap.as_object())?;
            // NB: Making the string allocates, which collects no garbage while the snapshot is taken.
            let key = key.to_value(self.vm);
            ProxyGetKind::Trap {
                trap,
                key: key.0,
                key_cell: self.cell(key.as_cell()),
            }
        };
        Some(ProxyGetSnapshot {
            shape: self.cell(proxy.shape()),
            handler: self.property_cache_entry(caller, handler)?,
            kind,
        })
    }

    /// The object a monomorphic GetById on primitives always gives while the watched properties hold.
    fn primitive_property(
        &mut self,
        entry: &PropertyLookupCacheEntryData,
        receiver: PrimitiveReceiver,
        prototype: Gc<Object>,
        realm: Gc<Realm>,
    ) -> Option<PrimitivePropertySnapshot> {
        let shape = prototype.shape();
        if entry.shape != Some(ShapeKey::of(shape)) {
            return None;
        }
        // NB: An inherited %Object.prototype%.__proto__ getter returns the prototype of a fresh wrapper
        //     in the getter's realm. Watch the chain starting at the wrapper prototype for shadowing and
        //     the holder's slot for a replacement of the getter.
        if entry.entry_type == PropertyLookupCacheEntryType::GetPropertyInPrototypeChain {
            let getter = entry_accessor_function(entry)?;
            let cell = Value::from_object(getter.upcast::<Object>()).as_cell();
            if intrinsic_in_realm(self.vm, Some(cell), realm) != Some(Intrinsic::ObjectPrototypeProtoGetter) {
                return None;
            }
            let validity = shape.prototype_chain_validity()?;
            let holder = entry.prototype?.shape();
            if !validity.is_valid() || holder.was_slot_replaced(entry.property_offset) {
                return None;
            }
            let watchpoint = holder.watch_slot_for_replacements(self.vm, entry.property_offset)?;
            return Some(PrimitivePropertySnapshot {
                receiver,
                result: self.cell(prototype),
                intrinsic: None,
                watchpoint: self.cell(watchpoint),
                prototype_chain: Some(self.cell(validity)),
            });
        }
        if entry.entry_type != PropertyLookupCacheEntryType::GetOwnProperty
            || entry.prototype.is_some()
            || shape.is_dictionary()
            || entry.property_offset >= shape.property_count()
            || shape.was_slot_replaced(entry.property_offset)
        {
            return None;
        }
        let value = prototype.get_direct(entry.property_offset);
        if !value.is_object() {
            return None;
        }
        let watchpoint = shape.watch_slot_for_replacements(self.vm, entry.property_offset)?;
        Some(PrimitivePropertySnapshot {
            receiver,
            result: self.cell(value.as_object()),
            intrinsic: intrinsic_in_realm(self.vm, Some(value.as_cell()), realm),
            watchpoint: self.cell(watchpoint),
            prototype_chain: None,
        })
    }

    /// What the global variable caches of `executable`, whose frames run in the realm of `caller`, know about the global
    /// variables of the realm, as far as it still holds.
    fn globals(&mut self, executable: Gc<Executable>, caller: &Entry) -> GlobalsSnapshot {
        let realm = caller.realm;
        let object = realm.global_object();
        let environment = realm.global_declarative_environment();
        let environment_serial = environment.environment_serial_number();
        let shape = object.shape();
        let caches = self.snapshot.begin();
        for cache in executable.global_variable_caches() {
            let row = self.global_cache(cache, object, environment, environment_serial, shape, caller);
            self.snapshot.push(row);
        }
        let caches = self.snapshot.end(caches);
        GlobalsSnapshot {
            object: self.cell(object),
            declarative_environment: self.cell(environment),
            environment_serial,
            caches,
        }
    }

    /// What a global variable cache found, like `GetGlobal` and `SetGlobal` use it, if it still applies.
    fn global_cache(
        &mut self,
        cache: &GlobalVariableCache,
        object: Gc<Object>,
        environment: Gc<DeclarativeEnvironment>,
        environment_serial: u64,
        shape: Gc<Shape>,
        caller: &Entry,
    ) -> Option<GlobalCacheSnapshot> {
        let realm = caller.realm;
        if cache.environment_serial_number.get() != environment_serial {
            return None;
        }
        if let Some(entry) = cache.first_entry()
            && entry.shape == Some(ShapeKey::of(shape))
        {
            let value = object.get_direct(entry.property_offset);
            if value.is_accessor() {
                return None;
            }
            return Some(GlobalCacheSnapshot::Property {
                shape: self.cell(shape),
                dictionary_generation: shape.is_dictionary().then(|| shape.dictionary_generation()),
                offset: entry.property_offset,
                writes_data_property: entry.entry_type == PropertyLookupCacheEntryType::ChangeOwnProperty
                    && entry.writes_data_property,
                assigned: super::dependencies::global_object_slot_may_have_been_assigned(
                    self.vm,
                    &object,
                    entry.property_offset,
                ),
                value: self.global_value(value, realm, Some(caller)),
            });
        }
        if !cache.has_environment_binding_index.get() {
            return None;
        }
        let index = cache.environment_binding_index.get();
        let value = environment.get_initialized_binding_value_direct(index as usize);
        Some(GlobalCacheSnapshot::Binding {
            index,
            mutable: environment.binding_is_mutable(index as usize),
            assigned: environment.binding_may_have_been_assigned(index as usize),
            value: (!value.is_empty()).then(|| self.global_value(value, realm, Some(caller))),
        })
    }

    /// The value of a global variable. Functions are inlining candidates of the call sites of `caller`, if given,
    /// since the code may call them after passing them on, which no call feedback of `caller` records.
    fn global_value(&mut self, value: Value, realm: Gc<Realm>, caller: Option<&Entry>) -> GlobalValueSnapshot {
        let cell = value.is_cell().then(|| value.as_cell());
        GlobalValueSnapshot {
            bits: value.0,
            inline_executable: caller.and_then(|caller| self.inline_executable_index(cell, caller)),
            cell: cell.map(|cell| self.cell(cell)),
            is_plain_object: value.is_object() && core::ptr::eq(value.as_object().class(), Object::CLASS),
            stable_shape: (self.may_rely_on_stable_shapes && value.is_object())
                .then(|| value.as_object().shape())
                .filter(|shape| shape.is_stable())
                .map(|shape| self.cell(shape)),
            intrinsic: intrinsic_in_realm(self.vm, cell, realm),
            has_instance: self.ordinary_has_instance(value, realm),
            typed_array: value
                .is_object()
                .then(|| value.as_object().downcast::<TypedArrayBase>())
                .flatten()
                .and_then(|array| {
                    use crate::runtime::typed_array::Kind;
                    use libjs_jit::ir::TypedArrayElement;
                    let element = match array.kind() {
                        Kind::Uint8Array => TypedArrayElement::Uint8,
                        Kind::Uint8ClampedArray => TypedArrayElement::Uint8Clamped,
                        Kind::Int8Array => TypedArrayElement::Int8,
                        Kind::Uint16Array => TypedArrayElement::Uint16,
                        Kind::Int16Array => TypedArrayElement::Int16,
                        Kind::Uint32Array => TypedArrayElement::Uint32,
                        Kind::Int32Array => TypedArrayElement::Int32,
                        Kind::Float32Array => TypedArrayElement::Float32,
                        Kind::Float64Array => TypedArrayElement::Float64,
                        _ => return None,
                    };
                    let data_offset = array.cached_data_offset();
                    Some(TypedArraySnapshot {
                        element,
                        storage: (data_offset != TYPED_ARRAY_CACHED_DATA_OFFSET_INVALID)
                            .then(|| (CellId::from_address(array.as_ptr() as u64), data_offset as u64)),
                        fixed_length: (data_offset != TYPED_ARRAY_CACHED_DATA_OFFSET_INVALID)
                            .then(|| array.array_length().length())
                            .and_then(|length| u32::try_from(length).ok()),
                    })
                }),
        }
    }

    /// How `instanceof` with `value` on its right-hand side runs, if `value` is a function that inherits the
    /// `@@hasInstance` of `%Function.prototype%` of `realm`, which is neither writable nor configurable: its shape, where
    /// its `prototype` property is, and what tells that the objects it inherits through still have no `@@hasInstance`.
    fn ordinary_has_instance(&mut self, value: Value, realm: Gc<Realm>) -> Option<OrdinaryHasInstanceSnapshot> {
        if !value.is_function() || value.as_function().downcast::<BoundFunction>().is_some() {
            return None;
        }
        let function = value.as_object();
        let shape = function.shape();
        let function_prototype = realm.function_prototype();
        if !inherits_has_instance_from(self.vm, function, function_prototype) {
            return None;
        }
        // NB: The shape of the function tells its prototype. A function that does not inherit from %Function.prototype%
        //     directly, like a derived class, finds the method past the objects in between only while they and their
        //     prototypes stay as they are, which the prototype chain validity of the first of them tells.
        let prototype_chain_validity = match shape.prototype() {
            Some(prototype) if prototype == function_prototype => None,
            Some(prototype) => Some(
                prototype
                    .shape()
                    .prototype_chain_validity()
                    .filter(|validity| validity.is_valid())?,
            ),
            None => return None,
        };
        let (prototype_offset, _) = own_prototype_data_property(function)?;
        Some(OrdinaryHasInstanceSnapshot {
            shape: self.cell(shape),
            dictionary_generation: shape.is_dictionary().then(|| shape.dictionary_generation()),
            prototype_chain_validity: self.optional_cell(prototype_chain_validity),
            prototype_offset,
        })
    }

    fn inlined_function(&mut self, function: Gc<EcmascriptFunctionObject>) -> InlinedFunctionSnapshot {
        let realm = function.realm().expect("an ECMAScript function has a realm");
        let executable = function
            .bytecode_executable()
            .expect("an inlined function has an executable");
        InlinedFunctionSnapshot {
            function: self.cell(function),
            formal_parameter_count: function.formal_parameter_count(),
            strict: executable.is_strict_mode(),
            uses_this: function.uses_this(),
            global_this: self.cell(realm.global_environment().global_this_value()),
            realm: self.cell(realm),
            shared_data: self.cell(function.shared_data()),
            super_base: self.super_base(function),
            // NB: Arrow functions resolve new.target through their environments.
            has_own_new_target: function.this_mode() != ThisMode::Lexical,
        }
    }

    /// The base of `super` property access in `function`, if its home object gets its prototype from its shape.
    fn super_base(&mut self, function: Gc<EcmascriptFunctionObject>) -> Option<SuperBaseSnapshot> {
        let home = function.home_object()?;
        let home_shape = home.shape();
        if home_shape.is_dictionary() || !home.has_ordinary_get_prototype_of() {
            return None;
        }
        Some(SuperBaseSnapshot {
            home: self.cell(home),
            home_shape: self.cell(home_shape),
            prototype: home_shape.prototype().map(|prototype| self.cell(prototype)),
        })
    }

    fn inlined_builtin(&mut self, function: Gc<NativeJavaScriptBackedFunction>) -> InlinedFunctionSnapshot {
        let realm = function.realm();
        let shared_data = function.shared_data();
        InlinedFunctionSnapshot {
            function: self.cell(function),
            formal_parameter_count: shared_data.formal_parameter_count(),
            strict: shared_data.strict(),
            uses_this: true,
            global_this: self.cell(realm.global_environment().global_this_value()),
            realm: self.cell(realm),
            shared_data: self.cell(shared_data),
            super_base: None,
            has_own_new_target: true,
        }
    }

    /// Whether the target of a call site can be inlined, per the inlining contract in the JIT design.
    fn inlining_candidate(
        &self,
        target: Option<Gc<CellHeader>>,
        caller_realm: Gc<Realm>,
    ) -> Option<Gc<EcmascriptFunctionObject>> {
        let function = ecmascript_function(target)?;
        // NB: can_inline_call() rules out generators, async functions and class constructors.
        if !function.can_inline_call()
            || function.needs_environment_or_this_value_resolution()
            || function.contains_direct_call_to_eval()
            || function.realm() != Some(caller_realm)
        {
            return None;
        }
        let limit = self.vm.jit.options.inline_max_size;
        (instruction_count(&function.inline_call_executable(), limit) <= limit).then_some(function)
    }

    fn inline_executable_index(&mut self, target: Option<Gc<CellHeader>>, caller: &Entry) -> Option<u32> {
        if let Some(builtin) = builtin_inlining_candidate(target, caller.realm) {
            return self.inlined_builtin_index(builtin, caller);
        }
        let function = self.inlining_candidate(target, caller.realm)?;
        self.inlined_function_index(function, caller)
    }

    /// Adds a builtin written in JavaScript as an inlining candidate. Builtins are always inlined, outside the
    /// inlining budget: their calls are what the code would otherwise spend the most on.
    fn inlined_builtin_index(&mut self, builtin: Gc<NativeJavaScriptBackedFunction>, caller: &Entry) -> Option<u32> {
        let function = InlinedFunction::Builtin(builtin);
        if let Some(index) = self.indices.get(&function) {
            return Some(*index);
        }
        if caller.depth + 1 > self.vm.jit.options.inline_depth {
            return None;
        }
        let executable = builtin.shared_data().executable()?;
        if executable.has_debugger_breakpoints() {
            return None;
        }
        // NB: A callee still in WarmingUp has collected no feedback, so inlining it would only fill the caller with
        //     NoFeedback exits. Its own calls warm it up.
        if executable.interpreter_tier() == super::InterpreterTier::WarmingUp {
            return None;
        }
        let index = u32::try_from(self.entries.len()).expect("the executable count fits in u32");
        self.entries.push(Entry {
            executable,
            function: Some(function),
            realm: builtin.realm(),
            depth: caller.depth + 1,
        });
        self.indices.insert(function, index);
        Some(index)
    }

    /// Adds a function as an inlining candidate of the call sites of `caller`. The snapshot only bounds the candidates
    /// it captures by their size and depth; the graph builder decides which it inlines, within the budget of
    /// `InliningLimits`.
    fn inlined_function_index(&mut self, function: Gc<EcmascriptFunctionObject>, caller: &Entry) -> Option<u32> {
        if let Some(index) = self.indices.get(&InlinedFunction::Ecmascript(function)) {
            return Some(*index);
        }
        let executable = function.bytecode_executable()?;
        if executable.has_debugger_breakpoints() {
            return None;
        }
        // NB: A callee still in WarmingUp has collected no feedback, so inlining it would only fill the caller with
        //     NoFeedback exits. Its own calls warm it up.
        if executable.interpreter_tier() == super::InterpreterTier::WarmingUp {
            return None;
        }
        if caller.depth + 1 > self.vm.jit.options.inline_depth {
            return None;
        }
        let index = u32::try_from(self.entries.len()).expect("the executable count fits in u32");
        self.entries.push(Entry {
            executable,
            function: Some(InlinedFunction::Ecmascript(function)),
            realm: function.realm().expect("an ECMAScript function has a realm"),
            depth: caller.depth + 1,
        });
        self.indices.insert(InlinedFunction::Ecmascript(function), index);
        Some(index)
    }

    /// Describes how the single callee of a call site forwarded its calls, if the snapshot can describe it.
    fn forwarded_call(&mut self, call: CallSite<'_>, caller: &Entry) -> Option<ForwardedCallSnapshot> {
        let (forwarding, target) = if let Some(target) = call.forwarded_target() {
            let forwarding = match call.forwarding.get() {
                forwarding if forwarding == CallFeedbackForwarding::Apply as u8 => Forwarding::Apply,
                forwarding if forwarding == CallFeedbackForwarding::Call as u8 => Forwarding::Call,
                forwarding if forwarding == CallFeedbackForwarding::Bound as u8 => Forwarding::Bound,
                forwarding if forwarding == CallFeedbackForwarding::Callback as u8 => Forwarding::Callback,
                _ => return None,
            };
            (forwarding, target)
        } else {
            // NB: Until revocation the proxy's target never changes, so the call site need only remember the proxy.
            let proxy = call.target()?.downcast::<ProxyObject>()?;
            if !proxy.is_function() || proxy.shape().realm() != caller.realm {
                return None;
            }
            let (target, handler) = proxy.target_and_handler()?;
            let (trap, handler) = self.proxy_trap(handler, StaticPropertyLookupCacheSite::ProxyApply, &NAMES.apply)?;
            let target = if handler.entry_type == PropertyLookupCacheEntryType::GetMissingProperty {
                Value::from_object(target)
            } else if trap.is_function() {
                trap
            } else {
                return None;
            };
            let lookup = self.property_cache_entry(caller, handler)?;
            (Forwarding::Proxy(self.snapshot.add(&[lookup])), target.as_cell())
        };
        let bound = match forwarding {
            Forwarding::Bound => Some(call.target()?.downcast::<BoundFunction>()?),
            _ => None,
        };
        let mut snapshot = ForwardedCallSnapshot {
            forwarding,
            target: self.cell(target),
            target_intrinsic: intrinsic_in_realm(self.vm, Some(target), caller.realm),
            argument_count: u32::from(call.forwarded_argument_count.get()),
            inline_executable: match bound {
                Some(bound) if bound.bound_arguments().len() > ForwardedCallSnapshot::MAX_INLINED_BOUND_ARGUMENTS => {
                    None
                }
                _ => self.inline_executable_index(Some(target), caller),
            },
            bound_this: 0,
            bound_arguments_start: 0,
            bound_argument_count: 0,
            native_call: None,
            direct_call: List::empty(),
        };
        if forwarding == Forwarding::Callback {
            self.describe_callback(&mut snapshot, call, target, caller);
        }
        let passes_arguments_on = match bound {
            Some(bound) => bound.bound_arguments().is_empty(),
            None => forwarding == Forwarding::Call,
        };
        if passes_arguments_on
            && let Some((function, entry)) = native_function_call_target(self.vm, target, caller.realm)
        {
            snapshot.native_call = Some(NativeCallTarget {
                function: self.cell(function),
                realm: self.cell(function.realm()),
                entry,
                direct_getter: None,
                host_member: host_member_of(self.vm, entry),
            });
        }
        // NB: Only calls of inlining candidates and of native functions use the bound values.
        if let Some(bound) = bound
            && (snapshot.inline_executable.is_some() || snapshot.native_call.is_some())
        {
            // NB: The bound function, which the code checks the callee against and so embeds, keeps its bound values
            //     alive. The snapshot notes their cells, which keeps them in place until the code is installed.
            let bound_arguments = bound.bound_arguments();
            snapshot.bound_this = self.value_bits(bound.bound_this());
            snapshot.bound_arguments_start = u32::try_from(self.bound_arguments.len()).ok()?;
            snapshot.bound_argument_count = u32::try_from(bound_arguments.len()).ok()?;
            for &value in bound_arguments {
                let bits = self.value_bits(value);
                self.bound_arguments.push(bits);
            }
        }
        Some(snapshot)
    }

    /// Describes the callback that the single callee of a call site, a builtin written in JavaScript, called back,
    /// like `call_feedback()` describes the single callee of a call site: which intrinsic it is, if it is one of the
    /// code's realm, and how JIT code can call it directly. The builtin's calls of its callback are built from this.
    fn describe_callback(
        &mut self,
        snapshot: &mut ForwardedCallSnapshot,
        call: CallSite<'_>,
        target: Gc<CellHeader>,
        caller: &Entry,
    ) {
        let closures = call.flags.get() & call_feedback_flags::FORWARDED_CLOSURES != 0;
        // NB: The template of a direct call's function environment is one of the executable whose call it is, and the
        //     builtin calls its callback, not the executable this site is in. Like methods of prototypes, callbacks
        //     that need a function environment get no direct call.
        if let Some(function) = ecmascript_function(Some(target))
            .filter(|function| function.can_inline_call() && !function.function_environment_needed())
        {
            let target = self.direct_call_target_snapshot(function, None, closures);
            snapshot.direct_call = self.snapshot.add(&[target]);
        } else if !closures && let Some((function, entry)) = native_function_call_target(self.vm, target, caller.realm)
        {
            snapshot.native_call = Some(NativeCallTarget {
                function: self.cell(function),
                realm: self.cell(function.realm()),
                entry,
                direct_getter: None,
                host_member: host_member_of(self.vm, entry),
            });
        }
    }

    /// Describes the single constructor of a construct site if JIT code can inline its construct: a base constructor
    /// (whose construct only creates `this` before running its body), or a derived constructor whose chain of
    /// [[Prototype]]s up to such a base constructor are derived constructors, with a function object of a shape that has
    /// its "prototype" as a data property holding an object.
    fn construct_target(&mut self, target: Option<Gc<CellHeader>>, caller: &Entry) -> Option<ConstructTarget> {
        let function = ecmascript_function(target)?;
        let inlinable = |constructor: Gc<EcmascriptFunctionObject>| {
            constructor.has_constructor()
                && !constructor.allocates_function_environment()
                && !constructor.contains_direct_call_to_eval()
                && constructor.realm() == Some(caller.realm)
                // NB: The frame of a derived constructor holds its this value (see
                //     `function_with_frame_as_this_environment()`).
                && (constructor.constructor_kind() == ConstructorKind::Base
                    || !constructor.shared_data().function_environment_has_this_binding())
        };
        // NB: The constructors super() constructs with, from the target's parent down to a base constructor. Each
        //     level is one inlined call deeper.
        // NB: Making the shape of `this` below may collect garbage.
        let chain = MarkedVec::new(self.vm);
        chain.push(function);
        loop {
            let constructor = chain.get(chain.len() - 1).expect("the chain starts with the target");
            if !inlinable(constructor) {
                return None;
            }
            if constructor.constructor_kind() == ConstructorKind::Base {
                break;
            }
            if chain.len() > self.vm.jit.options.inline_depth as usize {
                return None;
            }
            chain.push(ecmascript_function(
                constructor.prototype().map(|parent| parent.upcast::<CellHeader>()),
            )?);
        }
        // NB: Class constructors cannot be called, only constructed, so their executable is no inline call executable,
        //     but it runs in an inline frame for a construct all the same.
        let limit = MAX_INLINED_CONSTRUCT_INSTRUCTION_COUNT;
        for level in 0..chain.len() {
            let constructor = chain.get(level).expect("the level is in the chain");
            // NB: An object with more properties gets a dictionary shape, which is its own.
            if constructor.private_methods_count() + constructor.fields_count()
                > MAX_TRANSITIONS_BEFORE_CONVERTING_TO_DICTIONARY as usize
            {
                return None;
            }
            if instruction_count(&*constructor.bytecode_executable()?, limit) > limit {
                return None;
            }
        }
        // NB: GetSuperConstructor in each derived constructor reads its [[Prototype]] from its shape.
        for level in 0..chain.len() - 1 {
            let constructor = chain.get(level).expect("the level is in the chain");
            if constructor.shape().is_dictionary() || !constructor.has_ordinary_get_prototype_of() {
                return None;
            }
        }
        let function_shape = function.shape();
        if function_shape.is_dictionary() {
            return None;
        }
        let metadata = function_shape.lookup(&NAMES.prototype)?;
        let prototype = function.get_direct(metadata.offset);
        if !prototype.is_object() {
            return None;
        }
        let prototype = prototype.as_object();
        // 10.1.13 OrdinaryCreateFromConstructor ( constructor, intrinsicDefaultProto [ , internalSlotsList ] ), https://tc39.es/ecma262/#sec-ordinarycreatefromconstructor
        // NB: The new object gets the shape of an empty object with the prototype, like Object's constructor with a
        //     prototype gives it.
        let empty_shape = caller.realm.intrinsics().empty_object_shape();
        let this_shape = if empty_shape.prototype() == Some(prototype) {
            empty_shape
        } else {
            empty_shape.create_prototype_transition(self.vm, Some(prototype))
        };
        let base = chain
            .get(chain.len() - 1)
            .expect("the chain ends with a base constructor");
        let (private_methods, shape_before_fields) = self.private_methods(base, this_shape);
        let (field_definitions, body_this_shape) = self.field_definitions(base, shape_before_fields);
        let index = self.inlined_function_index(function, caller)?;
        let mut indices = vec![index];
        for level in 1..chain.len() {
            let entry = self.entries[*indices.last().expect("the chain starts with the target") as usize];
            let parent = chain.get(level).expect("the level is in the chain");
            indices.push(self.inlined_function_index(parent, &entry)?);
        }
        if chain.len() == 1
            && let Some(shape) = body_this_shape
        {
            self.construct_this_shapes.insert(index, shape);
        }
        let mut super_constructor = None;
        for level in (0..chain.len() - 1).rev() {
            let target = SuperConstructTarget {
                executable: indices[level + 1],
                function: self.cell(chain.get(level + 1).expect("the level is in the chain")),
                function_shape: self.cell(chain.get(level).expect("the level is in the chain").shape()),
                derived: level + 2 < chain.len(),
            };
            self.super_constructors.insert(indices[level], target);
            super_constructor = Some(target);
        }
        Some(ConstructTarget {
            executable: index,
            function_shape: self.cell(function_shape),
            prototype_offset: metadata.offset,
            prototype: self.cell(prototype),
            this_shape: self.cell(this_shape),
            reserve: base.shared_data().current_construct_reserve(),
            private_methods: self.snapshot.add(&private_methods),
            field_definitions: self.snapshot.add(&field_definitions),
            super_constructor,
        })
    }

    /// The initializers of the fields of `function`, whose executable is that of `entry`, if it is a class constructor.
    fn field_initializers(
        &mut self,
        function: Gc<EcmascriptFunctionObject>,
        entry: &Entry,
    ) -> Option<FieldInitializersSnapshot> {
        // NB: Other constructors that run the code of the compiled function have other initializers.
        let is_only_function = entry.function.is_some() || function.shared_data().closure_count() == ClosureCount::One;
        if !is_only_function {
            return None;
        }
        let mut inline_executables = Vec::with_capacity(function.fields_count());
        for index in 0..function.fields_count() {
            inline_executables.push(match function.field(index).initializer {
                ClassFieldInitializer::Function(initializer) => {
                    self.inline_executable_index(Some(initializer.upcast::<CellHeader>()), entry)
                }
                ClassFieldInitializer::Value(_) | ClassFieldInitializer::Empty => None,
            });
        }
        inline_executables
            .iter()
            .any(Option::is_some)
            .then(|| FieldInitializersSnapshot {
                constructor: self.cell(function),
                inline_executables: self.snapshot.add(&inline_executables),
            })
    }

    /// What the private methods of the base constructor `constructor`, whose construct creates `this` with `shape`, do to
    /// it, and the shape it has after that.
    fn private_methods(
        &mut self,
        constructor: Gc<EcmascriptFunctionObject>,
        shape: Gc<Shape>,
    ) -> (Vec<PrivateMethodSnapshot>, Gc<Shape>) {
        let mut shape = shape;
        let mut methods = Vec::new();
        for index in 0..constructor.private_methods_count() {
            // 7.3.29 PrivateMethodOrAccessorAdd ( O, method ), https://tc39.es/ecma262/#sec-privatemethodoraccessoradd
            // 5. Append method to O.[[PrivateElements]].
            let method = constructor.private_method(index);
            let attributes = attributes_for(method.value, PropertyAttributes::default());
            shape = shape.create_put_transition(self.vm, &method.key.property_key(), attributes);
            methods.push(PrivateMethodSnapshot {
                offset: shape.property_count() - 1,
                new_shape: self.cell(shape),
                value: self.value_bits(method.value),
                cell: self.cell(method.value.as_cell()),
            });
        }
        (methods, shape)
    }

    /// What the fields of the base constructor `constructor`, whose `this` has `shape` before them, do to it, up to the
    /// first field that is not added by its shape, and the shape `this` has when the body of the constructor starts, if
    /// that is known.
    fn field_definitions(
        &mut self,
        constructor: Gc<EcmascriptFunctionObject>,
        shape: Gc<Shape>,
    ) -> (Vec<FieldDefinitionSnapshot>, Option<Gc<Shape>>) {
        let mut definitions = Vec::new();
        let mut shape = shape;
        for index in 0..constructor.fields_count() {
            let field = constructor.field(index);
            let key = field.name.storage_key();
            // NB: Fields with index names go to the indexed elements.
            if key.is_number() {
                return (definitions, None);
            }
            // 7.3.33 DefineField ( receiver, fieldRecord ), https://tc39.es/ecma262/#sec-definefield
            // 5. If fieldName is a Private Name, then
            //    a. Perform ? PrivateFieldAdd(receiver, fieldName, initValue).
            // 6. Else,
            //    a. Assert: IsPropertyKey(fieldName) is true.
            //    b. Perform ? CreateDataPropertyOrThrow(receiver, fieldName, initValue).
            // NB: For a property the object has from an earlier field of the same name, this sets the value like the
            //     interpreter does, and otherwise it adds the property.
            let from = self.cell(shape);
            let definition = match shape.lookup(&key) {
                Some(metadata) => FieldDefinitionSnapshot {
                    shape: from,
                    offset: metadata.offset,
                    new_shape: None,
                },
                None => {
                    let attributes = match field.name {
                        ClassElementName::PropertyKey(_) => DEFAULT_ATTRIBUTES,
                        ClassElementName::PrivateName(_) => PropertyAttributes::new(Attribute::WRITABLE),
                    };
                    shape = shape.create_put_transition(self.vm, &key, attributes);
                    FieldDefinitionSnapshot {
                        shape: from,
                        offset: shape.property_count() - 1,
                        new_shape: Some(self.cell(shape)),
                    }
                }
            };
            definitions.push(definition);
        }
        (definitions, Some(shape))
    }

    /// The environment of direct calls of `function`: Some(None) if they need none of their own, and Some(index of
    /// the template) if JIT code can allocate it. Frames of functions without one of their own have the function's
    /// [[Environment]], and those of arrow functions resolve `this` through it.
    fn direct_call_environment(&mut self, function: Gc<EcmascriptFunctionObject>) -> Option<Option<u32>> {
        if !function.function_environment_needed() {
            return Some(None);
        }
        let cells = &mut self.cells;
        let template =
            function_environment_template(self.vm, function, &mut self.snapshot, |cell| note_cell(cells, cell))?;
        let index = u32::try_from(self.environment_templates.len()).ok()?;
        self.environment_templates.push(template);
        Some(Some(index))
    }

    fn direct_call_target_snapshot(
        &mut self,
        function: Gc<EcmascriptFunctionObject>,
        environment: Option<u32>,
        closures: bool,
    ) -> DirectCallTarget {
        let executable = function.inline_call_executable();
        let entry = self
            .vm
            .jit
            .entry_table
            .as_ref()
            .expect("the VM has a JIT entry table while the JIT is on")
            .entry_address(executable.head.jit_entry_slot.get());
        DirectCallTarget {
            function: self.inlined_function(function),
            executable: self.cell(executable),
            entry,
            registers_and_locals_count: executable.registers_and_locals_count(),
            registers_and_locals_and_constants_count: executable.head.registers_and_locals_and_constants_count.get(),
            function_fields: self.frame_fields(function),
            environment,
            closures,
        }
    }

    /// The target through which JIT code may call `object`, a method a prototype held or the function of an accessor,
    /// directly, if it can and its calls need no function environment (whose template would belong to the executable
    /// of the call).
    fn method_direct_call(&mut self, object: Gc<Object>) -> Option<DirectCallTarget> {
        let function = as_ecmascript_function_object(object)?;
        if !function.can_inline_call() || function.function_environment_needed() {
            return None;
        }
        Some(self.direct_call_target_snapshot(function, None, false))
    }

    fn own_keys(&mut self, call: CallSite<'_>, intrinsic: Option<Intrinsic>) -> Option<OwnKeysSnapshot> {
        use crate::runtime::object_constructor::OwnPropertyList;
        let list = match intrinsic? {
            Intrinsic::ObjectKeys => OwnPropertyList::Keys,
            Intrinsic::ObjectValues => OwnPropertyList::Values,
            Intrinsic::ObjectEntries => OwnPropertyList::Entries,
            Intrinsic::ObjectGetOwnPropertyNames => OwnPropertyList::Names,
            Intrinsic::ObjectGetOwnPropertySymbols => OwnPropertyList::Symbols,
            Intrinsic::ReflectOwnKeys => OwnPropertyList::AllKeys,
            _ => return None,
        };
        let shape = call.argument_shape()?;
        if shape.is_dictionary() {
            return None;
        }
        let count = i32::try_from(shape.own_key_count(list)).ok()?;
        let mut result = OwnKeysSnapshot {
            shape: self.cell(shape),
            count,
            storage: None,
            keys: Default::default(),
            values: Default::default(),
        };
        if list.reads_values() {
            let all_default = shape.has_default_string_properties_in_order();
            // Limit the number of loads and pair allocations. Even above
            // the limit, the count is constant if no getter can run.
            if count > 16 || (list == OwnPropertyList::Entries && count > 8) {
                return all_default.then_some(result);
            }
            result.values = if all_default {
                self.list((0..shape.property_count()).map(|offset| OwnValueSlot {
                    offset,
                    holds_data: true,
                }))
            } else {
                let plan = shape.enumerable_string_offsets(self.vm);
                self.list(plan.offsets.iter().map(|&offset| {
                    OwnValueSlot {
                        offset,
                        holds_data: shape
                            .attributes_at_offset(offset)
                            .is_some_and(|attributes| attributes.is_writable()),
                    }
                }))
            };
            if list == OwnPropertyList::Values {
                return Some(result);
            }
        }

        // A shared buffer needs just one embedded cell. For short lists that
        // have needed private copies before, or span two buffers, the code
        // can initialize the individual elements directly.
        const MAX_INLINED_KEYS: i32 = 32;
        let Some([first, second]) = shape.cached_own_keys(list) else {
            return Some(result);
        };
        if list != OwnPropertyList::Entries
            && second.is_empty()
            && let Some(cell) = first.storage()
            && (count > MAX_INLINED_KEYS || !cell.has_been_copied())
        {
            result.storage = Some(self.cell(cell));
        } else if count <= MAX_INLINED_KEYS {
            let keys = self.snapshot.begin();
            for buffer in [first, second] {
                for &value in buffer.values() {
                    let bits = self.value_bits(value);
                    self.snapshot.push(bits);
                }
            }
            result.keys = self.snapshot.end(keys);
        }
        Some(result)
    }

    fn call_feedback(&mut self, call: CallSite<'_>, entry: &Entry) -> CallFeedbackSnapshot {
        let target = call.target();
        let flags = call.flags.get();
        let monomorphic = flags & call_feedback_flags::POLYMORPHIC == 0;
        // NB: The compiler knows a builtin of another realm only as a native callee (see `intrinsic_in_realm()`): not as
        //     an intrinsic, and not as a builtin that forwards the site's calls.
        let foreign_builtin = target
            .and_then(|target| target.downcast::<RawNativeFunction>())
            .is_some_and(|function| function.realm() != entry.realm);
        let mut snapshot = CallFeedbackSnapshot {
            target: self.optional_cell(target),
            flags,
            value: call.value.get(),
            target_intrinsic: intrinsic_in_realm(self.vm, target, entry.realm),
            target_builtin: target.and_then(|target| target.downcast::<RawNativeFunction>()?.builtin()),
            ..CallFeedbackSnapshot::default()
        };
        if monomorphic && snapshot.target_intrinsic == Some(Intrinsic::GetStringIterator) {
            self.iterator_kinds |= keyed_feedback_bits::STRING_ITERATOR;
        }
        // NB: The call cache keeps the last callee it was linked to, which the snapshot knows as an intrinsic like the
        //     first one, and only if it is another function.
        if !monomorphic
            && let Some(last) = call.last_linked_callee().filter(|last| Some(*last) != target)
            && let Some(intrinsic) = intrinsic_in_realm(self.vm, Some(last), entry.realm)
        {
            snapshot.last_intrinsic = Some((self.cell(last), intrinsic));
        }
        let direct_target = direct_call_target(call);
        if monomorphic || direct_target.is_some() {
            snapshot.inline_executable = self.inline_executable_index(target, entry);
        }
        if monomorphic {
            if flags & call_feedback_flags::SAW_CONSTRUCT != 0 {
                snapshot.construct = self.construct_target(target, entry);
            }
            if !foreign_builtin && flags & call_feedback_flags::NO_SINGLE_ARGUMENT_SHAPE == 0 {
                let argument_shape = if snapshot.target_intrinsic == Some(Intrinsic::ObjectCreate) {
                    call.argument_shape()
                        .filter(|shape| {
                            shape.realm() == entry.realm
                                && shape.property_count() == 0
                                && !shape.is_dictionary()
                                && !shape.is_prototype_shape()
                                && !shape.is_non_extensible()
                        })
                        .map(|shape| ArgumentShapeSnapshot::Create {
                            prototype: self.optional_cell(shape.prototype()),
                            shape: self.cell(shape),
                        })
                } else {
                    self.own_keys(call, snapshot.target_intrinsic)
                        .map(ArgumentShapeSnapshot::OwnKeys)
                };
                snapshot.argument_shape = self.snapshot.add_optional(argument_shape);
            }
            if target.is_some() && !foreign_builtin && flags & call_feedback_flags::FORWARDED_POLYMORPHIC == 0 {
                let forwarded = self.forwarded_call(call, entry);
                snapshot.forwarded = self.snapshot.add_optional(forwarded);
            }
        }
        // NB: The environment of a direct call's function environment is the target's, so closures with their own
        //     environments are only called directly if they need no function environment.
        if let Some((function, closures)) = direct_target
            && let Some(environment) = self.direct_call_environment(function)
            && !(closures && environment.is_some())
        {
            let target = self.direct_call_target_snapshot(function, environment, closures);
            snapshot.direct_call = self.snapshot.add(&[target]);
        } else if let Some((function, entry)) = native_call_target(self.vm, call, entry.realm) {
            snapshot.native_call = Some(NativeCallTarget {
                function: self.cell(function),
                realm: self.cell(function.realm()),
                entry,
                direct_getter: function
                    .downcast::<DirectGetterFunction>()
                    .map(|getter| getter.descriptor),
                host_member: host_member_of(self.vm, entry),
            });
        }
        snapshot
    }

    /// The target through which JIT code may call an accessor's function, whose cell is `function_cell`, directly,
    /// if it is a raw native function.
    fn native_accessor_target(
        &mut self,
        function: Gc<FunctionObject>,
        function_cell: CellId,
    ) -> Option<NativeCallTarget> {
        let native_function = function.downcast::<RawNativeFunction>()?;
        let entry = NonZeroU64::new(native_function.native_function(self.vm)? as usize as u64)?;
        Some(NativeCallTarget {
            function: function_cell,
            realm: self.cell(native_function.realm()),
            entry: Some(entry),
            direct_getter: function
                .downcast::<DirectGetterFunction>()
                .map(|getter| getter.descriptor),
            host_member: host_member_of(self.vm, Some(entry)),
        })
    }

    /// The closure templates of an inlined function, whose frames JIT code creates closures in like the compiled
    /// function's. Inlined frames have no private environment of their own, so a function with one has none.
    fn inlined_closure_templates(
        &mut self,
        entry: &Entry,
        function: Gc<EcmascriptFunctionObject>,
    ) -> List<Option<ClosureTemplateSnapshot>> {
        if function.private_environment().is_some() {
            return List::empty();
        }
        let index = self.indices[&InlinedFunction::Ecmascript(function)];
        let defer_gc = self.defer_gc;
        let templates = closure_templates(self.vm, entry.executable, function, defer_gc, &mut self.snapshot);
        for (template_index, template) in templates.iter().enumerate() {
            if let Some((sample, _)) = template {
                self.closure_samples.push((index, template_index, *sample));
            }
        }
        let cells = &mut self.cells;
        closure_template_snapshots(
            templates.into_inner(),
            |cell| note_cell(cells, cell),
            &mut self.sample_slots,
            defer_gc,
            &mut self.snapshot,
        )
    }

    fn descriptor_literals(&mut self, executable: &Executable, realm: Gc<Realm>) -> List<DescriptorLiteralSnapshot> {
        let prototype = realm.object_prototype();
        let Some(validity) = crate::runtime::property_descriptor::descriptor_prototype_watchpoint(&prototype) else {
            return List::empty();
        };
        let prototype_chain = self.cell(validity);
        let list = self.snapshot.begin();
        let shapes = executable.object_shape_caches().iter().filter_map(|cache| cache.get());
        // Empty literals use the realm's shape directly.
        for shape in core::iter::once(realm.intrinsics().new_object_shape()).chain(shapes) {
            if shape.prototype() != Some(prototype)
                || shape.is_dictionary()
                || shape.is_prototype_shape()
                || !shape.has_default_string_properties_in_order()
                || shape.lookup(&NAMES.get).is_some()
                || shape.lookup(&NAMES.set).is_some()
            {
                continue;
            }
            let row = DescriptorLiteralSnapshot {
                shape: self.cell(shape),
                prototype_chain,
                value: shape.lookup(&NAMES.value).map(|property| property.offset),
                flags: [&NAMES.writable, &NAMES.enumerable, &NAMES.configurable]
                    .map(|key| shape.lookup(key).map(|property| property.offset)),
            };
            self.snapshot.push(row);
        }
        self.snapshot.end(list)
    }

    /// For calls with a constant property name, snapshot own property test
    /// results or existing transitions to default data properties.
    fn literal_properties(
        &mut self,
        executable: &Executable,
        realm: Gc<Realm>,
        feedback: &ExecutableFeedback,
        calls: List<CallFeedbackSnapshot>,
    ) -> List<LiteralPropertySnapshot> {
        let list = self.snapshot.begin();
        for call in instructions::<op::Call>(executable) {
            let slot = usize::from(call.call_feedback);
            let Some(row) = self.snapshot[calls].get(slot) else {
                continue;
            };
            let Some(intrinsic) = row.target_intrinsic else {
                continue;
            };
            let Some(name) = constant_property_name(executable, call, intrinsic) else {
                continue;
            };
            let key = name.as_string().property_key(self.vm);
            if key.is_number() {
                continue;
            }
            if !matches!(
                intrinsic,
                Intrinsic::ObjectDefineProperty | Intrinsic::ReflectDefineProperty
            ) {
                if row.flags & (call_feedback_flags::POLYMORPHIC | call_feedback_flags::NO_SINGLE_ARGUMENT_SHAPE) == 0
                    && let Some(shape) = feedback.call_site(call.call_feedback).argument_shape()
                    && !shape.is_dictionary()
                {
                    let result = ArgumentShapeSnapshot::OwnProperty {
                        shape: self.cell(shape),
                        key: name.0,
                        enumerable: shape.lookup(&key).map(|property| property.attributes.is_enumerable()),
                    };
                    let snapshot = self.snapshot.add_optional(Some(result));
                    self.snapshot[calls][slot].argument_shape = snapshot;
                }
                continue;
            }
            let intrinsics = realm.intrinsics();
            // Bound the number of literal shapes considered for each call.
            let literals = executable
                .object_shape_caches()
                .iter()
                .take(16)
                .filter_map(|cache| cache.get());
            let empty = [intrinsics.new_object_shape(), intrinsics.empty_object_shape()];
            for target in empty.into_iter().chain(literals) {
                if target.is_dictionary()
                    || target.is_prototype_shape()
                    || target.is_non_extensible()
                    || !target.has_default_string_properties_in_order()
                {
                    continue;
                }
                if let Some(property) = target.lookup(&key) {
                    let row = LiteralPropertySnapshot {
                        key: name.0,
                        target: self.cell(target),
                        offset: property.offset,
                        addition: None,
                    };
                    self.snapshot.push(row);
                    continue;
                }
                for bits in 0..=DEFAULT_ATTRIBUTES.bits() {
                    let attributes = PropertyAttributes::new(bits);
                    if let Some(result) = target.cached_forward_transition(&key, attributes) {
                        let flags = [
                            attributes.is_writable(),
                            attributes.is_enumerable(),
                            attributes.is_configurable(),
                        ];
                        let row = LiteralPropertySnapshot {
                            key: name.0,
                            target: self.cell(target),
                            offset: target.property_count(),
                            addition: Some((self.cell(result), flags)),
                        };
                        self.snapshot.push(row);
                    }
                }
            }
        }
        self.snapshot.end(list)
    }

    /// The snapshot of an executable of the snapshot.
    fn executable_snapshot(&mut self, entry: &Entry) -> ExecutableSnapshot {
        let vm = self.vm;
        let Entry { executable, realm, .. } = *entry;
        // NB: Builtins never create arguments objects.
        let arguments_function = match entry.function {
            None => self.target.function(),
            Some(InlinedFunction::Ecmascript(function)) => Some(function),
            Some(InlinedFunction::Builtin(_)) => None,
        };
        let bytecode = executable.bytecode();

        // NB: Value feedback is only up to date once the values the interpreter recorded since the last update are
        //     folded in.
        // NB: Executables that never left the plain tier have no feedback arrays yet, and an inlined callee may be one.
        let feedback = executable.ensure_feedback();
        feedback.update_value_feedback();
        let mut has_property_calls = false;
        let call = self.snapshot.begin();
        for call in feedback.call_sites() {
            let row = self.call_feedback(call, entry);
            has_property_calls |= row.target_intrinsic.and_then(property_key_index).is_some();
            self.snapshot.push(row);
        }
        let call = self.snapshot.end(call);
        let mut literal_properties = List::empty();
        let mut descriptor_literals = List::empty();
        if has_property_calls {
            literal_properties = self.literal_properties(&executable, realm, feedback, call);
            if !self.snapshot[literal_properties].is_empty() {
                descriptor_literals = self.descriptor_literals(&executable, realm);
            }
        }
        let mut keyed_bits = 0;
        let keyed = self.list(feedback.keyed_sites().map(|keyed| {
            let bits = keyed.bits.get();
            keyed_bits |= bits;
            KeyedFeedbackSnapshot { bits }
        }));
        self.iterator_kinds |= keyed_bits & keyed_feedback_bits::ITERATOR_KINDS_MASK;
        let feedback = FeedbackSnapshot {
            arith: self.list(feedback.arith().iter().map(core::cell::Cell::get)),
            value: self.list(feedback.value().iter().map(core::cell::Cell::get)),
            cache_value: self.list(feedback.cache_value().iter().map(core::cell::Cell::get)),
            call,
            keyed,
            bound_arguments: self.snapshot.add(&self.bound_arguments),
        };
        self.bound_arguments.clear();

        let index = entry.function.and_then(|function| self.indices.get(&function));
        let construct_this_shape = index.and_then(|index| self.construct_this_shapes.get(index)).copied();
        let super_constructor = index.and_then(|index| self.super_constructors.get(index)).copied();
        let primitive_prototypes = PrimitivePrototypes::of_realm(vm, realm);
        let property_caches = self.snapshot.begin();
        for (index, cache) in executable.property_lookup_caches().iter().enumerate() {
            let mut row = self.property_cache(entry, index, construct_this_shape, &primitive_prototypes);
            let proxy_get = self.proxy_get(entry, cache);
            row.proxy_get = self.snapshot.add_optional(proxy_get);
            self.snapshot.push(row);
        }
        let property_caches = self.snapshot.end(property_caches);
        let object_shape_caches = self.snapshot.begin();
        for cache in executable.object_shape_caches() {
            let row = cache.get().map(|shape| self.shape(shape));
            self.snapshot.push(row);
        }
        let object_shape_caches = self.snapshot.end(object_shape_caches);
        let environment_templates = self.snapshot.add(&self.environment_templates);
        self.environment_templates.clear();

        let intrinsics = realm.intrinsics();
        // NB: The same rule as ExecutionContext::keeps_private_environment().
        let frame_function = match entry.function {
            Some(InlinedFunction::Ecmascript(function)) => Some(function),
            Some(InlinedFunction::Builtin(_)) => None,
            None => self.target.function(),
        };
        let frames_read_private_environment_from_function =
            frame_function.is_some() && !executable.keeps_own_environments();
        let (imports, namespace_exports) = self.imports(entry);
        let (captured_bindings, final_bindings) = arguments_function
            .map(|function| self.captured_bindings(function, executable, realm))
            .unwrap_or_default();
        ExecutableSnapshot {
            frames_read_private_environment_from_function,
            rest_parameter_is_only_forwarded: executable.rest_parameter_is_only_forwarded(),
            bytecode: self.snapshot.add(bytecode),
            bytecode_address: bytecode.as_ptr() as u64,
            layout: FrameLayout {
                number_of_registers: executable.number_of_registers(),
                registers_and_locals_count: executable.registers_and_locals_count(),
                number_of_constants: executable.constant_count(),
                number_of_arguments: executable.number_of_arguments(),
            },
            variable_ranges: if vm.debugging_enabled() {
                let list = self.snapshot.begin();
                let first_local = executable.number_of_registers();
                self.snapshot
                    .extend((0..executable.local_variable_names().len()).map(|index| {
                        let (start, end) = executable.local_variable_range(index);
                        (first_local + index as u32, start, end)
                    }));
                // NB: The register of the environment around that one is reserved, so it is always live.
                let variable_environment = executable
                    .lazy_environment()
                    .and_then(|environment| environment.variable_environment.as_ref());
                self.snapshot.extend(
                    variable_environment
                        .iter()
                        .map(|variables| (variables.register, variables.body_start, u32::MAX)),
                );
                self.snapshot.end(list)
            } else {
                List::empty()
            },
            constants: {
                for &constant in executable.constants() {
                    self.value_bits(constant);
                }
                self.list(executable.constants().iter().map(|constant| constant.0))
            },
            string_constants_are_interned: executable
                .constants()
                .iter()
                .all(|constant| !constant.is_string() || constant.as_string().is_interned()),
            short_string_constants: self.list(executable.constants().iter().map(|constant| {
                if constant.is_string() {
                    constant.as_string().short_string_word().unwrap_or(0)
                } else {
                    0
                }
            })),
            exception_handlers: self.list(executable.exception_handlers().iter().map(|handler| ExceptionHandler {
                start_offset: handler.start_offset,
                end_offset: handler.end_offset,
                handler_offset: handler.handler_offset,
            })),
            exit_sites: self.snapshot.add(&executable.jit_exit_sites_for_recompile()),
            builtin_exit_sites: if entry.function.is_none() {
                let sites = executable.map_jit_builtin_exit_sites(|builtin, pc, kind| (self.cell(builtin), pc, kind));
                self.list(sites)
            } else {
                List::empty()
            },
            feedback,
            property_caches,
            property_caches_address: executable.property_lookup_caches().as_ptr() as u64,
            cell: self.cell(executable),
            function: entry.function.map(|function| match function {
                InlinedFunction::Ecmascript(function) => self.inlined_function(function),
                InlinedFunction::Builtin(function) => self.inlined_builtin(function),
            }),
            function_fields: match entry.function {
                Some(InlinedFunction::Ecmascript(function)) => Some(self.frame_fields(function)),
                // NB: The compiled function's script tells which inlined calls
                //     run in it.
                None => Some(self.compiled_function_fields),
                Some(InlinedFunction::Builtin(_)) => None,
            },
            private_environment: match entry.function {
                Some(InlinedFunction::Ecmascript(function)) => self.optional_cell(function.private_environment()),
                _ => None,
            },
            captured_bindings,
            final_bindings,
            own_environment_ranges: self.snapshot.add(
                executable
                    .lazy_environment()
                    .map_or(&[], |environment| &environment.ranges),
            ),
            imports,
            namespace_exports,
            builtin: match entry.function {
                None => matches!(self.target, CompileTarget::Builtin),
                Some(function) => matches!(function, InlinedFunction::Builtin(_)),
            },
            mapped_arguments_alias_parameters: arguments_function
                .is_some_and(|function| !function.shared_data().mapped_argument_names().is_empty()),
            supports_legacy_arguments: arguments_function
                .is_some_and(|function| function.supports_legacy_caller_or_arguments()),
            null_prototype_shape: Some(self.cell(intrinsics.empty_object_shape())),
            iterator_result_shape: Some(self.cell(intrinsics.iterator_result_object_shape())),
            new_object_shape: Some(self.shape(intrinsics.new_object_shape())),
            string_prototype: Some(self.cell(primitive_prototypes.string)),
            number_prototype: Some(self.cell(primitive_prototypes.number)),
            boolean_prototype: primitive_prototypes.boolean.map(|prototype| self.cell(prototype)),
            symbol_prototype: self.optional_cell(primitive_prototypes.symbol),
            bigint_prototype: self.optional_cell(primitive_prototypes.bigint),
            object_shape_caches,
            descriptor_literals,
            literal_properties,
            closure_templates: match entry.function {
                None => self.closure_templates,
                Some(InlinedFunction::Ecmascript(function)) => self.inlined_closure_templates(entry, function),
                Some(InlinedFunction::Builtin(_)) => List::empty(),
            },
            environment_templates,
            lexical_environment_templates: if entry.function.is_none() {
                self.lexical_environment_templates
            } else {
                List::empty()
            },
            // NB: Builtins written in JavaScript never access global variables by name.
            globals: (!matches!(entry.function, Some(InlinedFunction::Builtin(_))))
                .then(|| self.globals(executable, entry)),
            super_constructor,
            field_initializers: frame_function.and_then(|constructor| self.field_initializers(constructor, entry)),
            property_key_names: self.list(executable.property_keys().iter().map(|key| {
                if key.is_string() {
                    key.as_string().raw_identity() as u64
                } else {
                    0
                }
            })),
        }
    }

    /// Captured bindings of functions whose lexical environment is always their closure's environment, while the
    /// function has no other closure, so that every frame running the code sees these bindings.
    ///
    /// The first ones are those that hold objects but may be assigned again. Their loads are guarded, so a reassignment
    /// or a closure created later can change the value safely. A binding whose guard failed at any of its loads
    /// changes, so none of its loads speculates on it again.
    ///
    /// The others keep their values (see `DeclarativeEnvironment::final_binding_value()`), and the code depends on that.
    fn captured_bindings(
        &mut self,
        function: Gc<EcmascriptFunctionObject>,
        executable: Gc<Executable>,
        realm: Gc<Realm>,
    ) -> (
        List<(EnvironmentCoordinate, GlobalValueSnapshot)>,
        List<FinalBindingSnapshot>,
    ) {
        if function.allocates_function_environment() || function.shared_data().closure_count() != ClosureCount::One {
            return Default::default();
        }
        let loads = executable
            .jit_state()
            .captured_binding_loads
            .get_or_init(|| captured_binding_loads(&executable));
        let exit_sites = executable.jit_exit_sites();
        let changed: Vec<EnvironmentCoordinate> = loads
            .iter()
            .filter(|&&(_, pc)| exit_sites.contains(&(pc, ExitKind::UnexpectedValue)))
            .map(|&(coordinate, _)| coordinate)
            .collect();
        let mut final_bindings: Vec<FinalBindingSnapshot> = Vec::new();
        let bindings = self.snapshot.begin::<(EnvironmentCoordinate, GlobalValueSnapshot)>();
        for &(coordinate, _) in loads {
            let is_captured = self
                .snapshot
                .rows_of(&bindings)
                .iter()
                .any(|(captured, _)| *captured == coordinate)
                || final_bindings.iter().any(|binding| binding.coordinate == coordinate);
            if is_captured {
                continue;
            }
            let mut environment = function.environment();
            for _ in 0..coordinate.hops {
                environment = environment.and_then(|environment| environment.outer_environment());
                if environment.is_none() {
                    break;
                }
            }
            let Some(environment) = environment else {
                continue;
            };
            let Some(environment) = environment.as_declarative_environment() else {
                continue;
            };
            if coordinate.index as usize >= environment.binding_count.get() as usize {
                continue;
            }
            let index = coordinate.index as usize;
            let is_immutable = !environment.binding_is_mutable(index);
            if (is_immutable || self.may_rely_on_unassigned_bindings)
                && let Some(value) = environment.final_binding_value(self.vm, index)
            {
                final_bindings.push(FinalBindingSnapshot {
                    coordinate,
                    value: self.global_value(value, realm, None),
                    shared_data: self.cell(function.shared_data()),
                    environment: self.cell(Gc::from_ref(environment)),
                    is_immutable,
                });
                continue;
            }
            let value = environment.get_initialized_binding_value_direct(index);
            if value.is_object() && !changed.contains(&coordinate) {
                let row = (coordinate, self.global_value(value, realm, None));
                self.snapshot.push(row);
            }
        }
        let bindings = self.snapshot.end(bindings);
        (bindings, self.snapshot.add(&final_bindings))
    }

    /// What the imports and the exports of imported namespace objects give that the executable of `entry` reads.
    fn imports(&mut self, entry: &Entry) -> (List<ImportSnapshot>, List<NamespaceExportSnapshot>) {
        // The code of an executable belongs to one module, like the functions that run it.
        let script_or_module = match entry.function {
            None => match self.target.function() {
                Some(function) => function.script_or_module(),
                None => self.vm.running_execution_context_ref().script_or_module(),
            },
            Some(InlinedFunction::Ecmascript(function)) => function.script_or_module(),
            Some(InlinedFunction::Builtin(_)) => ScriptOrModule::Empty,
        };
        let ScriptOrModule::Module(module) = script_or_module else {
            return Default::default();
        };
        let Some(module) = module.downcast::<SourceTextModule>() else {
            return Default::default();
        };
        let executable = entry.executable;
        let loads = executable
            .jit_state()
            .import_loads
            .get_or_init(|| import_loads(&executable));

        let imports = self.snapshot.begin();
        for &import_index in &loads.imports {
            let target = module.import_target(self.vm, import_index);
            if let Some(binding) = self.module_binding(target, entry) {
                self.snapshot.push((import_index, binding));
            }
        }
        let imports = self.snapshot.end(imports);

        let namespace_exports = self.snapshot.begin();
        for &(import_index, property) in &loads.members {
            let Some(ExportTarget::Namespace(namespace)) = module.import_target(self.vm, import_index) else {
                continue;
            };
            let key = executable.property_key(property as usize);
            if key.is_symbol() {
                continue;
            }
            let target = namespace
                .downcast::<ModuleNamespaceObject>()
                .and_then(|namespace| namespace.export_target(self.vm, key));
            if let Some(binding) = self.module_binding(target, entry) {
                let row = (Value::from_object(namespace).0, property, binding);
                self.snapshot.push(row);
            }
        }
        (imports, self.snapshot.end(namespace_exports))
    }

    /// What an import or export that reads `target` gives, unless its binding is still uninitialized.
    fn module_binding(&mut self, target: Option<ExportTarget>, caller: &Entry) -> Option<ModuleBindingSnapshot> {
        let realm = caller.realm;
        match target? {
            ExportTarget::Namespace(namespace) => {
                let value = self.global_value(Value::from_object(namespace), realm, None);
                Some(ModuleBindingSnapshot::Constant(value))
            }
            ExportTarget::Binding {
                environment,
                binding_index,
            } => {
                let value = environment.get_initialized_binding_value_direct(binding_index);
                if value.is_empty() {
                    return None;
                }
                let value = self.global_value(value, realm, Some(caller));
                Some(if environment.binding_is_mutable(binding_index) {
                    ModuleBindingSnapshot::Binding {
                        environment: self.cell(environment),
                        index: u32::try_from(binding_index).expect("binding indices fit in u32"),
                        value,
                    }
                } else {
                    ModuleBindingSnapshot::Constant(value)
                })
            }
        }
    }
}

/// The imports that `executable` reads. The members are those of the namespace objects that a GetImport loads right
/// before, where the bytecode generator puts it.
fn import_loads(executable: &Executable) -> ImportLoads {
    let bytecode = executable.bytecode();
    let mut loads = ImportLoads::default();
    let mut last_import = None;
    let mut pc = 0;
    // This reads the instructions in place, like captured_binding_loads().
    while pc < bytecode.len() {
        let opcode = bytecode[pc];
        let at = u32::try_from(pc).expect("bytecode offsets fit in u32");
        match OpCode::from_u8(opcode) {
            Some(OpCode::GetImport) => {
                let instruction = instruction_at::<op::GetImport>(executable, at);
                let import_index = instruction.import_index;
                if !loads.imports.contains(&import_index) {
                    loads.imports.push(import_index);
                }
                last_import = Some((instruction.dst.0, import_index));
            }
            Some(OpCode::GetById) => {
                let instruction = instruction_at::<op::GetById>(executable, at);
                if let Some((register, import_index)) = last_import
                    && instruction.base.0 == register
                {
                    let property = instruction.property.index_in(bytecode);
                    let member = (
                        import_index,
                        u32::try_from(property).expect("property key indices fit in u32"),
                    );
                    if !loads.members.contains(&member) {
                        loads.members.push(member);
                    }
                }
            }
            _ => {}
        }
        let Ok(length) = instruction_length_from_bytes(opcode, bytecode, pc) else {
            return ImportLoads::default();
        };
        pc += length;
    }
    loads
}

/// The coordinate and PC of each captured binding load, or none if the code may
/// change its lexical environment and therefore access other bindings.
fn captured_binding_loads(executable: &Executable) -> Box<[(EnvironmentCoordinate, u32)]> {
    let bytecode = executable.bytecode();
    let Ok(end) = u32::try_from(bytecode.len()) else {
        return Box::default();
    };
    let lazy_environment = executable.lazy_environment();
    let mut loads = Vec::new();
    let mut pc = 0;
    // NB: Read the binding instructions in place. Decoding the other instructions would also copy their
    //     variable-length operands, which this walk never needs.
    while pc < end {
        let at = pc as usize;
        let opcode = bytecode[at];
        let Some(opcode_kind) = OpCode::from_u8(opcode) else {
            return Box::default();
        };
        match opcode_kind {
            // NB: Outside of these parts, the code of such a function runs in the environment of its closure.
            _ if lazy_environment.is_some_and(|environment| environment.may_exist_at(pc)) => {}
            OpCode::CreateFunctionEnvironment => {}
            OpCode::CreateLexicalEnvironment if lazy_environment.is_some() => {}
            OpCode::SetLexicalEnvironment if lazy_environment.is_some() => {}
            OpCode::SetLexicalEnvironment
            | OpCode::CreateLexicalEnvironment
            | OpCode::CreateVariableEnvironment
            | OpCode::EnterObjectEnvironment
            | OpCode::NewClass
            | OpCode::CallDirectEval
            | OpCode::CallDirectEvalWithArgumentArray
            | OpCode::Debugger => return Box::default(),
            OpCode::GetBinding | OpCode::GetInitializedBinding | OpCode::GetImmutableBinding => {
                let coordinate = match opcode_kind {
                    OpCode::GetBinding => instruction_at::<op::GetBinding>(executable, pc).cache.get(),
                    OpCode::GetInitializedBinding => {
                        instruction_at::<op::GetInitializedBinding>(executable, pc).cache.get()
                    }
                    _ => instruction_at::<op::GetImmutableBinding>(executable, pc).cache.get(),
                };
                loads.push((
                    EnvironmentCoordinate {
                        hops: coordinate.hops,
                        index: coordinate.index,
                    },
                    pc,
                ));
            }
            _ => {}
        }
        let Ok(length) = instruction_length_from_bytes(opcode, bytecode, at) else {
            return Box::default();
        };
        pc += length as u32;
    }
    loads.into_boxed_slice()
}

/// Captures the snapshot of a compile job for `executable` in the running frame. `osr_pc` is the loop back edge
/// whose tier-up budget ran out, if a loop triggered the compile.
pub(super) fn capture_snapshot<'d>(
    vm: &Vm,
    executable: Gc<Executable>,
    target: CompileTarget,
    realm: Gc<Realm>,
    osr_pc: Option<u32>,
    defer_gc: &'d DeferGc<'_>,
) -> CapturedSnapshot<'d> {
    let function = target.function();
    let compiled_function_fields = match function {
        Some(function) => function_frame_fields(function),
        None => FunctionFrameFields {
            script_or_module: ScriptOrModuleSlot::new(vm.running_execution_context_ref().script_or_module()).word(),
            ..FunctionFrameFields::default()
        },
    };
    let mut spare_snapshot = super::compile_queue::spare_snapshot();
    let mut snapshot = SnapshotWriter::new(&mut spare_snapshot, super::compile_queue::spare_open_lists());
    // NB: These allocate (and so may collect garbage), which they do before anything is captured.
    let allocation = allocation_infos(vm, realm, defer_gc, &mut snapshot);
    // NB: Closures that top-level code creates have its environments, which the code does not know.
    let closure_templates = match function {
        Some(function) => closure_templates(vm, executable, function, defer_gc, &mut snapshot),
        None => defer_gc.cover((0..executable.shared_function_data_count()).map(|_| None).collect()),
    };
    let closure_samples = closure_templates
        .iter()
        .map(|template| template.as_ref().map(|(sample, _)| *sample))
        .collect::<Vec<_>>();
    let mut cells = Vec::with_capacity(TYPICAL_CELL_COUNT);
    cells.extend_from_slice(&allocation.cells);
    let mut builder = SnapshotBuilder {
        vm,
        defer_gc,
        snapshot,
        cells,
        entries: vec![Entry {
            executable,
            function: None,
            realm,
            depth: 0,
        }],
        indices: HashMap::default(),
        target,
        may_rely_on_stable_shapes: executable.may_rely_on_stable_shapes(),
        may_rely_on_unassigned_bindings: executable.may_rely_on_unassigned_bindings(),
        compiled_function_fields,
        closure_templates: List::empty(),
        closure_samples: Vec::new(),
        sample_slots: Vec::new(),
        environment_templates: Vec::new(),
        bound_arguments: Vec::new(),
        lexical_environment_templates: List::empty(),
        construct_this_shapes: HashMap::default(),
        super_constructors: HashMap::default(),
        iterator_kinds: 0,
    };
    if let Some(function) = function {
        note_frame_field_cells(&mut builder.cells, function);
    }
    let cells = &mut builder.cells;
    builder.closure_templates = closure_template_snapshots(
        closure_templates.into_inner(),
        |cell| note_cell(cells, cell),
        &mut builder.sample_slots,
        defer_gc,
        &mut builder.snapshot,
    );
    builder.lexical_environment_templates =
        lexical_environment_templates(vm, executable, realm, &mut builder.snapshot, |cell| {
            note_cell(cells, cell)
        });
    // NB: executable_snapshot() appends the inlining candidates it finds.
    let mut index = 0;
    while index < builder.entries.len() {
        let entry = builder.entries[index];
        let row = builder.executable_snapshot(&entry);
        builder.snapshot.add_executable(row);
        index += 1;
    }
    // NB: Calls of closures the code creates can be inlined without feedback, as calls of the function its closure
    //     templates are samples of. These come last, so that they take what is left of the inlining budget. Their
    //     snapshots may have closure templates in turn.
    let mut samples = closure_samples
        .into_iter()
        .enumerate()
        .filter_map(|(template_index, sample)| Some((0, template_index, sample?)))
        .collect::<Vec<_>>();
    samples.append(&mut builder.closure_samples);
    while !samples.is_empty() {
        for (executable_index, template_index, sample) in samples {
            let creator = builder.entries[executable_index as usize];
            let inline_executable = builder.inline_executable_index(Some(sample.upcast::<CellHeader>()), &creator);
            // NB: A snapshot that had no room for an executable has no row for it (see `Snapshot::is_complete()`).
            let Some(executable) = builder.snapshot.executables.get(executable_index as usize) else {
                continue;
            };
            let templates = executable.closure_templates;
            if let Some(Some(template)) = builder.snapshot[templates].get_mut(template_index) {
                template.inline_executable = inline_executable;
            }
        }
        while index < builder.entries.len() {
            let entry = builder.entries[index];
            let row = builder.executable_snapshot(&entry);
            builder.snapshot.add_executable(row);
            index += 1;
        }
        samples = core::mem::take(&mut builder.closure_samples);
    }
    let mut runtime = super::runtime_info::runtime_info(vm, realm, allocation, defer_gc);
    // NB: Code that embeds the prototypes of the runtime info lists them as embedded cells.
    builder.cell(realm.array_prototype());
    builder.cell(realm.object_prototype());
    runtime.array_iterator_next = builder.optional_cell(array_iterator_next(vm, realm));
    // NB: Code only iterates Maps, Sets and strings with their builtin iterators and array iterators as themselves where
    //     a GetIterator instruction got iterators of that kind before (see `keyed_feedback_bits::ITERATOR_KINDS_MASK`).
    //     Code without such an instruction needs neither the next method nor the watchpoint set of the kind, and
    //     getting them makes the functions of the next methods, watchpoint sets and, for Maps and Sets, the
    //     intrinsics of the kind, which realms create when something first asks for them.
    let iterator_kinds = builder.iterator_kinds;
    let seen = |kind: u32| iterator_kinds & kind != 0;
    let intrinsics = realm.intrinsics();
    if seen(keyed_feedback_bits::MAP_ITERATOR) {
        runtime.map_iterator_next = builder.optional_cell(builtin_next(
            vm,
            realm,
            intrinsics.map_iterator_prototype(),
            Builtin::MapIteratorPrototypeNext,
        ));
        runtime.map_iteration_watchpoint_set =
            builder.optional_cell(realm_watchpoints::map_iteration_watchpoint_set(vm, realm));
    }
    if seen(keyed_feedback_bits::SET_ITERATOR) {
        runtime.set_iterator_next = builder.optional_cell(builtin_next(
            vm,
            realm,
            intrinsics.set_iterator_prototype(),
            Builtin::SetIteratorPrototypeNext,
        ));
        runtime.set_iteration_watchpoint_set =
            builder.optional_cell(realm_watchpoints::set_iteration_watchpoint_set(vm, realm));
    }
    if seen(keyed_feedback_bits::STRING_ITERATOR) {
        runtime.string_iterator_next = builder.optional_cell(builtin_next(
            vm,
            realm,
            intrinsics.string_iterator_prototype(),
            Builtin::StringIteratorPrototypeNext,
        ));
        if let Some(watchpoint) = builder.optional_cell(realm_watchpoints::string_iteration_watchpoint_set(vm, realm)) {
            let symbol = vm.well_known_symbols().iterator;
            let method = realm
                .string_prototype(vm)
                .get_without_side_effects(vm, &PropertyKey::from(symbol));
            runtime.string_iteration = Some(StringIterationSnapshot {
                symbol: Value::from_symbol(symbol).0,
                method: builder.cell(method.as_object()),
                watchpoint,
            });
        }
        runtime.string_iterator_return_watchpoint_set =
            builder.optional_cell(realm_watchpoints::string_iterator_return_watchpoint_set(vm, realm));
    }
    if seen(keyed_feedback_bits::ARRAY_ITERATOR) {
        runtime.array_iterator_iteration_watchpoint_set =
            builder.optional_cell(realm_watchpoints::array_iterator_iteration_watchpoint_set(vm, realm));
    }
    runtime.array_iterator_return_watchpoint_set = builder.optional_cell(
        realm
            .array_iterator_return_watchpoint_set
            .get()
            .filter(|set| set.is_valid()),
    );
    runtime.default_array_prototype_chain_watchpoint_set = builder.optional_cell(
        realm_watchpoints::default_array_prototype_chain_watchpoint_set(vm, realm),
    );
    // NB: Code that reads the cells of the realm embeds the realm.
    builder.cell(realm);
    runtime.array_iterator_next_watchpoint_set_address =
        realm_watchpoints::array_iterator_next_watchpoint_set_address(realm);
    runtime.array_iterator_method_watchpoint_set_address =
        realm_watchpoints::array_iterator_method_watchpoint_set_address(realm);
    let options = &vm.jit.options;
    let SnapshotBuilder {
        snapshot,
        cells,
        entries,
        sample_slots,
        ..
    } = builder;
    super::compile_queue::give_back_open_lists(snapshot.finish());
    let mut snapshot = spare_snapshot;
    snapshot.runtime = runtime;
    snapshot.options = {
        CompileOptions {
            dump_ir: options.dump_ir,
            dump_passes: options.dump_passes,
            dump_asm: options.dump_asm,
            verify_ir: options.verify_ir,
            osr_pc,
            runs_once: matches!(target, CompileTarget::TopLevel),
            is_debuggable: vm.debugging_enabled(),
            inlining: InliningLimits {
                always_inlined_instructions: ALWAYS_INLINED_INSTRUCTION_COUNT,
                max_instructions: options.inline_max_size,
                budget_instructions: options.inline_budget,
                max_construct_instructions: MAX_INLINED_CONSTRUCT_INSTRUCTION_COUNT,
                max_depth: options.inline_depth,
            },
            coverage: options.coverage.is_some(),
            stress: StressOptions {
                exit_countdown: vm.jit.stress_exit_countdown_address(),
                osr_at_every_loop: options.stress_osr,
                few_registers: options.stress_registers,
            },
        }
    };
    CapturedSnapshot {
        snapshot,
        cells: defer_gc.cover(cells),
        sample_slots: defer_gc.cover(sample_slots),
        snapshot_executables: defer_gc.cover(
            entries
                .iter()
                .map(|entry| SnapshotExecutable {
                    executable: entry.executable,
                    function: entry.function,
                    known_exit_sites: entry.executable.jit_exit_site_count(),
                    known_builtin_exit_sites: entry.executable.jit_builtin_exit_site_count(),
                    property_cache_sizes: entry
                        .executable
                        .property_lookup_caches()
                        .iter()
                        .map(speculated_cache_size)
                        .collect(),
                })
                .collect(),
        ),
    }
}
