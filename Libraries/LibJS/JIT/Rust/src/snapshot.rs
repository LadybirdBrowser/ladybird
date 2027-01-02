/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Everything the compiler gets to see, captured on the main thread.
//!
//! A snapshot is plain data: it never points into the GC heap. Cells are
//! identified by `CellId`, which is only ever compared. The main thread keeps
//! every referenced cell alive until the compiled code is installed or the
//! compile job is abandoned.
//!
//! A snapshot is tables. Every type in it is a plain value, and where one has a list of something, it has a `List`:
//! rows that are next to each other in the one block of memory that holds all the lists of the snapshot. So a
//! snapshot owns no heap block, however much it holds. Its memory serves the next snapshot (see
//! `Snapshot::clear()`), and all of it can go back to the system when no compile is running.

use core::marker::PhantomData;
use core::ops::{Deref, DerefMut, Index, IndexMut};

use ak::{Column, RowBlock};

use crate::ir::Builtin;
use crate::ir::DateGetter;
use crate::ir::Float64Function;
use crate::ir::Locations;

use crate::bytecode::EnvironmentCoordinate;
use crate::bytecode::ExceptionHandler;
use crate::bytecode::FrameLayout;
use crate::bytecode::OpCode;
use crate::code::ExitKind;

/// The address of the slot that holds the sample of a closure template (see `ClosureTemplateSnapshot::sample_slot`).
/// It is not a cell: the runtime keeps the slot where it is, and plain bits may hold it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SampleSlot(pub u64);

pub use crate::asm::relocation::{COMPRESSED_POINTER_SHIFT, CellId, CompressedCell};
pub use libjs_abi::feedback::{arith_feedback, call_feedback_flags, keyed_feedback_bits, value_feedback};
pub use libjs_abi::helper_call::{HelperCall, HelperOperand, HelperResult};

/// What a slot of a cell image holds, as tracing the cell found it. Bytes of the image outside its slots are plain
/// bits, whatever their value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellSlotHolds {
    /// A value, which is a cell if its tag says so.
    Value,
    /// The address of a cell, or 0.
    Cell,
    /// The compressed pointer of a cell, or 0.
    CompressedCell,
    /// A pointer into the cell itself, which a copy of the image must not keep.
    SelfPointer,
}

/// A slot of a cell image, `offset` bytes into the cell (see `CellSlotHolds`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellSlot {
    pub offset: u32,
    pub holds: CellSlotHolds,
}

/// One bytecode executable: the function being compiled (index 0) or an
/// inlining candidate.
///
/// The runtime's snapshot builder (`Libraries/LibJS/Rust/src/jit/snapshot.rs`)
/// adds inlining candidates for every Call feedback slot whose monomorphic
/// target qualifies (an ECMAScript function the interpreter can call inline,
/// without a function environment or `this` resolution through the
/// environment, not a class constructor, generator or async function, without
/// direct eval, in the caller's realm), recursively up to the inlining depth,
/// each with at most `LIBJS_JIT=inline-max-size=N` bytecode instructions. The
/// graph builder applies the inlining budget. Each function object is added
/// once, so the same index can be the target of several slots.
#[derive(Debug, Clone, Copy, Default)]
pub struct ExecutableSnapshot {
    /// Whether frames of the executable (of the compiled one, for index 0) get their private environment from their
    /// function rather than from the frame field, which holds an old value in them.
    pub frames_read_private_environment_from_function: bool,
    /// Whether the code makes no array for its rest parameter, which only its one `CallWithRestArguments` reads, to
    /// pass the arguments of its frame on (see `ExecutableData::rest_parameter_is_only_forwarded` in the runtime).
    pub rest_parameter_is_only_forwarded: bool,
    /// A copy of the assembled bytecode, exactly as the interpreter runs it.
    pub bytecode: List<u8>,
    /// The address of the executable's own bytecode on the main thread
    /// (`Executable::bytecode.data()`). Slow paths receive pointers to
    /// instructions in it, which the code embeds as immediates.
    pub bytecode_address: u64,
    pub layout: FrameLayout,
    /// For code compiled for a debugger: the tracked slots that it reads, each with the offsets of the bytecode from and
    /// up to which it does. These are the locals in scope, and the register with the environment that has more of them.
    pub variable_ranges: List<(u32, u32, u32)>,
    /// NaN-boxed constant values, in constant slot order.
    pub constants: List<u64>,
    /// Whether every string in `constants` is interned.
    pub string_constants_are_interned: bool,
    /// The storage word of every value in `constants` that is a short string, 0 for the others.
    pub short_string_constants: List<u64>,
    pub exception_handlers: List<ExceptionHandler>,
    /// Places where speculation already failed. The compiler never repeats a
    /// speculation of the same kind at the same pc.
    pub exit_sites: List<(u32, ExitKind)>,
    /// For the compiled executable only: places in builtins written in
    /// JavaScript (by their executable's cell) where its code exited while
    /// running them inlined. Code inlining a builtin consults these instead
    /// of the builtin's `exit_sites`, which come from all its callers.
    pub builtin_exit_sites: List<(CellId, u32, ExitKind)>,
    pub feedback: FeedbackSnapshot,
    /// The interpreter's property lookup caches, indexed like
    /// `Executable::property_lookup_caches`.
    pub property_caches: List<PropertyCacheSnapshot>,
    /// Address of the first cache word in the executable's fixed table on the main thread.
    pub property_caches_address: u64,
    /// The `Executable` cell itself.
    pub cell: CellId,
    /// The function object of an inlining candidate; `None` for index 0.
    pub function: Option<InlinedFunctionSnapshot>,
    /// The words of `function` its frames start with (see
    /// `FunctionFrameFields`), if known, for code that pushes frames of it.
    /// For index 0, those of the compiled function.
    pub function_fields: Option<FunctionFrameFields>,
    /// The `[[PrivateEnvironment]]` of an ECMAScript inlining candidate.
    /// Like `function_fields.environment`, it is fixed for that function,
    /// but other closures of the same executable can have a different one.
    pub private_environment: Option<CellId>,
    /// Object values of captured bindings at compile time. Each load must
    /// check the value before using it as a constant, since bindings and
    /// the environments of other closures sharing the executable may differ.
    pub captured_bindings: List<(EnvironmentCoordinate, GlobalValueSnapshot)>,
    /// The captured bindings that keep the value they had at compile time,
    /// in all frames of the executable. None of them is in
    /// `captured_bindings`.
    pub final_bindings: List<FinalBindingSnapshot>,
    /// The parts of the code, in order, that may run with an environment that the code of the function created inside
    /// the one of its function object, which the coordinates in `captured_bindings` and `final_bindings` start from.
    pub own_environment_ranges: List<(u32, u32)>,
    /// What the imports that the `GetImport` instructions read give, as far as it is known.
    pub imports: List<ImportSnapshot>,
    /// What the exports give that `GetById` instructions read from imported module namespace objects.
    pub namespace_exports: List<NamespaceExportSnapshot>,
    /// Whether this executable runs a builtin written in JavaScript. Its frames are
    /// set up like those of other builtins: with the environments of their
    /// caller's frame, and without a script or module.
    pub builtin: bool,
    /// Whether the function's mapped arguments object (made by `CreateArguments`
    /// of the mapped kind) aliases parameters, so that it changes when they do.
    pub mapped_arguments_alias_parameters: bool,
    /// Whether the snapshotted function has a legacy `arguments` property.
    /// Other closures of its executable need not have the same eligibility.
    pub supports_legacy_arguments: bool,
    /// The shape of an empty object with a null prototype in this realm.
    pub null_prototype_shape: Option<CellId>,
    /// The shape of { value, done } objects made by builtin iterators of this realm.
    pub iterator_result_shape: Option<CellId>,
    /// The shape `NewObject` gives an object without a cached shape: an
    /// empty shape with `%Object.prototype%` of the executable's realm.
    pub new_object_shape: Option<ShapeSnapshot>,
    /// `%String.prototype%` of the executable's realm, where `GetById`
    /// looks up the properties of strings, which have no own properties
    /// besides `length` and their indices (that `GetById` never names).
    pub string_prototype: Option<CellId>,
    /// `%Number.prototype%` of the executable's realm, where `GetById`
    /// and `GetByValue` look up the properties of numbers, which have no own properties.
    pub number_prototype: Option<CellId>,
    /// `%Boolean.prototype%` of the executable's realm, where `GetById`
    /// and `GetByValue` look up the properties of booleans, which have no own properties,
    /// if the realm created it. Booleans take the slow path otherwise.
    pub boolean_prototype: Option<CellId>,
    /// The other prototypes ToObject gives primitives, if created yet in the executable's realm.
    pub symbol_prototype: Option<CellId>,
    pub bigint_prototype: Option<CellId>,
    /// The shapes object literals reached before (`NewObject` with a cache
    /// index creates its object with that shape if there is one), indexed
    /// like `Executable::object_shape_caches`.
    pub object_shape_caches: List<Option<ShapeSnapshot>>,
    /// The literal shapes and transitions a defineProperty call can use.
    pub descriptor_literals: List<DescriptorLiteralSnapshot>,
    pub literal_properties: List<LiteralPropertySnapshot>,
    /// For the compiled function only: the closures its `NewFunction`
    /// instructions create, indexed by `shared_function_data_index`, if JIT
    /// code can create them by copying (see `FunctionAllocationInfo`).
    pub closure_templates: List<Option<ClosureTemplateSnapshot>>,
    /// For the compiled function only: how JIT code allocates the
    /// environments of its `CreateLexicalEnvironment` instructions itself,
    /// indexed by their layout, if it can.
    pub lexical_environment_templates: List<Option<LexicalEnvironmentTemplateSnapshot>>,
    /// The environments of direct calls (see `DirectCallTarget::environment`).
    pub environment_templates: List<EnvironmentTemplateSnapshot>,
    /// The property key table, as the words of the `Utf16FlyString`s of its
    /// string keys (which the executable keeps alive), or 0 for symbols.
    pub property_key_names: List<u64>,
    /// The global variables of the executable's realm that its `GetGlobal`
    /// and `SetGlobal` instructions access, if code may access them directly.
    pub globals: Option<GlobalsSnapshot>,
    /// For a derived constructor among the inlining candidates whose
    /// constructs JIT code can inline (see `ConstructTarget`): what its
    /// super() constructs with.
    pub super_constructor: Option<SuperConstructTarget>,
    /// For a class constructor whose fields have initializers that JIT code
    /// can inline: those.
    pub field_initializers: Option<FieldInitializersSnapshot>,
}

/// The initializers of the fields of `constructor`, which keep their
/// functions once the class is evaluated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldInitializersSnapshot {
    pub constructor: CellId,
    /// For each field, the index in `Snapshot::executables` of its
    /// initializer, if that is an inlining candidate.
    pub inline_executables: List<Option<u32>>,
}

/// The global object and the global declarative environment of a realm, and
/// what the global variable caches of an executable running in it know.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GlobalsSnapshot {
    pub object: CellId,
    /// The declarative environment record of the global environment, which
    /// holds the global `let`, `const` and `class` bindings.
    pub declarative_environment: CellId,
    /// The serial number of `declarative_environment`, which changes when
    /// it gets bindings, such as those a later script declares, which may
    /// then shadow properties of the global object.
    pub environment_serial: u64,
    /// Indexed like `Executable::global_variable_caches`: what each cache
    /// found, if it still applies.
    pub caches: List<Option<GlobalCacheSnapshot>>,
}

/// What a global variable cache found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlobalCacheSnapshot {
    /// Binding `index` of the global declarative environment, which keeps
    /// its bindings at their indices, with its value unless it was still
    /// uninitialized. Immutable bindings (`const`) keep their value once
    /// initialized, and so do mutable ones while nothing assigns them.
    Binding {
        index: u32,
        mutable: bool,
        /// Whether the binding may have been assigned since its
        /// initialization.
        assigned: bool,
        value: Option<GlobalValueSnapshot>,
    },
    /// The own data property at `offset` of the global object, which had
    /// `shape`, with its value. No binding of the global declarative
    /// environment shadows it while its serial number stays the same.
    Property {
        shape: CellId,
        /// For dictionary shapes, the generation the shape must still have.
        dictionary_generation: Option<u32>,
        offset: u32,
        /// Whether a `SetGlobal` may store into the property, which is a
        /// writable data property.
        writes_data_property: bool,
        /// Whether the property may have been assigned since it got the
        /// first value that is not undefined (see
        /// `Dependency::GlobalPropertyUnassigned`).
        assigned: bool,
        value: GlobalValueSnapshot,
    },
}

/// The index of an import, and what the import gives.
pub type ImportSnapshot = (u32, ModuleBindingSnapshot);

/// The encoded module namespace object and the index of the property key of an export, and what the export gives.
pub type NamespaceExportSnapshot = (u64, u32, ModuleBindingSnapshot);

/// What an import, or an export of a module namespace object, gives. Both name the same binding for good.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleBindingSnapshot {
    /// Always this value: a module namespace object, or the value of an initialized immutable binding.
    Constant(GlobalValueSnapshot),
    /// The value of the mutable binding `index` of the module environment `environment`, which was initialized, and
    /// held `value`.
    Binding {
        environment: CellId,
        index: u32,
        value: GlobalValueSnapshot,
    },
}

/// A captured binding that keeps its value while the dependencies
/// `OnlyClosure(shared_data)` and `CapturedBindingUnassigned { environment,
/// index }` hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FinalBindingSnapshot {
    pub coordinate: EnvironmentCoordinate,
    pub value: GlobalValueSnapshot,
    /// The shared data of the function whose frames find the binding at
    /// `coordinate`.
    pub shared_data: CellId,
    /// The environment the binding is in.
    pub environment: CellId,
    /// Whether the binding can never be assigned.
    pub is_immutable: bool,
}

/// The value of a global variable when the snapshot was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlobalValueSnapshot {
    /// The NaN-boxed value.
    pub bits: u64,
    /// The value's cell, for values that are cells, which code that folds
    /// the value embeds.
    pub cell: Option<CellId>,
    /// Whether the value is an object of the class of plain objects, whose only own string-keyed properties are those
    /// of its shape. The class of an object never changes.
    pub is_plain_object: bool,
    /// The object's shape, if the code may depend on it staying stable.
    pub stable_shape: Option<CellId>,
    /// Which intrinsic the value is, if it is one the compiler knows.
    pub intrinsic: Option<Intrinsic>,
    /// The snapshot executable of the value, if it is a function whose
    /// calls JIT code may inline.
    pub inline_executable: Option<u32>,
    /// How `instanceof` with the value on its right-hand side runs, if the
    /// value is a function that inherits `%Function.prototype%`'s
    /// `@@hasInstance` (which can never change): OrdinaryHasInstance with its
    /// `prototype` property.
    pub has_instance: Option<OrdinaryHasInstanceSnapshot>,
    /// Immutable typed-array properties, if this object is a numeric
    /// typed array.
    pub typed_array: Option<TypedArraySnapshot>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TypedArraySnapshot {
    pub element: crate::ir::TypedArrayElement,
    /// The fixed length while the cached storage offset stays valid.
    /// Resizable, shared and detached buffers have no cached storage.
    pub fixed_length: Option<u32>,
    /// The cell of the typed array and the offset of its data in the
    /// primitive storage cage, if it is cached (see
    /// `Dependency::TypedArrayStorage`).
    pub storage: Option<(CellId, u64)>,
}

/// A function whose `@@hasInstance` is `%Function.prototype%`'s, for as long
/// as it has `shape` (which has no `@@hasInstance` property) and the objects
/// between it and `%Function.prototype%` have none, with its `prototype` data
/// property at `prototype_offset`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrdinaryHasInstanceSnapshot {
    pub shape: CellId,
    /// For dictionary shapes, the generation the shape must still have.
    pub dictionary_generation: Option<u32>,
    /// The `WatchpointSet` cell that is valid while the objects the function
    /// inherits through, up to `%Function.prototype%`, stay as they are. A
    /// function whose prototype is `%Function.prototype%` has none.
    pub prototype_chain_validity: Option<CellId>,
    pub prototype_offset: u32,
}

/// A function object like the closures of one `NewFunction` instruction,
/// apart from their environments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClosureTemplateSnapshot {
    /// The address of the slot that holds the sample, a function object
    /// the closures are copies of, which is no cell: the code that copies
    /// the sample keeps the slot, and the sample may move.
    pub sample_slot: SampleSlot,
    /// The cells the words refer to, the shape and the shared function
    /// data of the sample, which code that copies the words embeds.
    pub shape: CellId,
    pub shared_data: CellId,
    /// Its bytes (see `FunctionAllocationInfo`), and the slots in them.
    pub words: List<u64>,
    pub slots: List<CellSlot>,
    /// The index in `Snapshot::executables` of the closures' executable, if
    /// calls of them can be inlined.
    pub inline_executable: Option<u32>,
}

/// A plain data descriptor with no inherited descriptor fields. The
/// prototype chain watchpoint guards the absence of the missing fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DescriptorLiteralSnapshot {
    pub shape: CellId,
    pub prototype_chain: CellId,
    pub value: Option<u32>,
    /// The slots of writable, enumerable and configurable, in that order.
    pub flags: [Option<u32>; 3],
}

/// A named data property defineProperty can add or update on a literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiteralPropertySnapshot {
    pub key: u64,
    pub target: CellId,
    pub offset: u32,
    /// For an addition, the cached transition and the values of writable,
    /// enumerable and configurable. An existing property has all three set.
    pub addition: Option<(CellId, [bool; 3])>,
}

/// A shape objects can be created with. Code that does so embeds it and must
/// list it in `CompiledCode::embedded_cells`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShapeSnapshot {
    pub shape: CellId,
    /// How many named properties objects of this shape have. JIT code can
    /// only allocate an object itself if they fit a size class
    /// (`ObjectAllocationInfo::size_class_for()`).
    pub property_count: u32,
    /// How many of them objects of this shape end up with where they get
    /// more, as far as the runtime knows.
    pub property_count_after_additions: u32,
}

/// The function object an inlining candidate executable belongs to. Code that
/// inlines it embeds `function` (the call target check compares against it)
/// and must list it in `CompiledCode::embedded_cells`.
///
/// To materialize the callee's frame, JIT code needs room on the interpreter
/// stack for `ExecutableSnapshot::frame_size(passed_argument_count)` bytes
/// (see `RuntimeOffsets::vm_interpreter_stack_top`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InlinedFunctionSnapshot {
    pub function: CellId,
    pub formal_parameter_count: u32,
    pub strict: bool,
    /// Whether the function reads its own `this` binding, which an arrow
    /// function does not have. If not, its frame's `this` value is never
    /// observed and may be left empty.
    pub uses_this: bool,
    /// The global `this` value of the function's realm, which non-strict
    /// functions see when called with a null or undefined `this`.
    pub global_this: CellId,
    /// The function's realm, which stays the same for its lifetime.
    pub realm: CellId,
    /// The function's `SharedFunctionInstanceData`, which all closures of
    /// the same function share.
    pub shared_data: CellId,
    /// What `super` property access in the function resolves its base to,
    /// if JIT code can tell (see `SuperBaseSnapshot`).
    pub super_base: Option<SuperBaseSnapshot>,
    /// Whether the function has a new.target of its own, which an arrow
    /// function does not have.
    pub has_own_new_target: bool,
}

/// The [[HomeObject]] of a method, an ordinary object with a shape that is
/// not a dictionary, so that its prototype, the base of `super` property
/// access in the method, stays `prototype` while it has `home_shape`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SuperBaseSnapshot {
    pub home: CellId,
    pub home_shape: CellId,
    /// The prototype, or None for null.
    pub prototype: Option<CellId>,
}

impl CallFeedbackSnapshot {
    /// The site's single callee and which intrinsic it is, if it is one.
    pub fn monomorphic_intrinsic(&self) -> Option<(CellId, Intrinsic)> {
        if self.flags & call_feedback_flags::POLYMORPHIC != 0 {
            return None;
        }
        Some((self.target?, self.target_intrinsic?))
    }

    /// The site's single callee, if it is the builtin function `builtin`.
    pub fn monomorphic_builtin(&self, builtin: Builtin) -> Option<CellId> {
        if self.flags & call_feedback_flags::POLYMORPHIC != 0 || self.target_builtin != Some(builtin) {
            return None;
        }
        self.target
    }

    /// The site's single callee if it is `Function.prototype.call`, whose
    /// calls JIT code makes by calling the `this` value directly.
    pub fn function_prototype_call_target(&self) -> Option<CellId> {
        if self.flags & call_feedback_flags::POLYMORPHIC != 0
            || self.target_intrinsic != Some(Intrinsic::FunctionPrototypeCall)
        {
            return None;
        }
        self.target
    }

    /// The native function that a generic call of this site, like the slow
    /// path of a builtin's helper where it declined, calls directly in a
    /// native frame (as `Op::CallNative` does) where the callee is the
    /// site's single native callee, or `Function.prototype.call` (the second
    /// cell) that forwarded every call to that native function, before it
    /// makes the dynamic call. The builder embeds the cells and reserves
    /// the frame for every `Call` and `CallConstruct` instruction this gives
    /// one for. A `CallConstruct` constructs it (see `NativeCallTarget`).
    pub fn native_call_of_generic_call(&self, snapshot: &Snapshot) -> Option<(NativeCallTarget, Option<CellId>)> {
        if let Some(native) = self.native_call.filter(|native| native.entry.is_some()) {
            return Some((native, None));
        }
        let call_function = self.function_prototype_call_target()?;
        let native = snapshot
            .optional(self.forwarded)
            .filter(|forwarded| forwarded.forwarding == Forwarding::Call)?
            .native_call
            .filter(|native| native.entry.is_some())?;
        Some((native, Some(call_function)))
    }
}

impl ExecutableSnapshot {
    /// The bytes an interpreter frame of this executable takes on the
    /// interpreter stack when called with `passed_argument_count` arguments,
    /// with `execution_context_size` = `RuntimeOffsets::execution_context_slots`.
    pub fn frame_size(&self, execution_context_size: u32, passed_argument_count: u32) -> u64 {
        let formal_parameter_count = self.function.map_or(0, |function| function.formal_parameter_count);
        let slots = u64::from(self.layout.registers_and_locals_count)
            + u64::from(self.layout.number_of_constants)
            + u64::from(passed_argument_count.max(formal_parameter_count));
        u64::from(execution_context_size) + 8 * slots
    }

    /// An inlined builtin takes its callback feedback and exit sites from the caller.
    /// A separately compiled builtin has its own feedback and exit sites.
    pub fn is_inlined_builtin(&self) -> bool {
        self.builtin && self.function.is_some()
    }

    /// Whether this is a function that is not strict (and no builtin).
    pub fn is_non_strict_function(&self) -> bool {
        !self.builtin && self.function.is_some_and(|function| !function.strict)
    }
}

/// A copy of the interpreter feedback of one executable, indexed by the
/// feedback slot indices in the bytecode. The bits mean the same as in
/// `Libraries/LibJS/Rust/src/layout/feedback.rs`.
#[derive(Debug, Clone, Copy, Default)]
pub struct FeedbackSnapshot {
    /// `ArithFeedback` bits.
    pub arith: List<u8>,
    /// `ValueFeedback` bits.
    pub value: List<u16>,
    /// The `ValueFeedback` bits of the sites of the property lookup caches, indexed like the caches.
    pub cache_value: List<u16>,
    pub call: List<CallFeedbackSnapshot>,
    pub keyed: List<KeyedFeedbackSnapshot>,
    /// The bound arguments of the bound functions that call sites forwarded
    /// to, as NaN-boxed values (see `ForwardedCallSnapshot::bound_arguments_start`).
    pub bound_arguments: List<u64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CallFeedbackSnapshot {
    /// The first callee seen at this site, if it is still alive.
    pub target: Option<CellId>,
    /// `CallFeedback::Flags` bits.
    pub flags: u8,
    /// `value_feedback` bits: the types of the values the calls returned.
    pub value: u16,
    /// The index in `Snapshot::executables` of `target`'s executable, if it is
    /// an inlining candidate.
    pub inline_executable: Option<u32>,
    /// `target`, if JIT code can call it directly.
    pub direct_call: OptionalRow<DirectCallTarget>,
    /// `target`, if it is a raw native function. JIT code can call it directly if it has an `entry`, and can replace
    /// a call of it with an intrinsic either way.
    pub native_call: Option<NativeCallTarget>,
    /// How `target` forwarded the calls of this site, if it always forwarded
    /// them the same way to the same function.
    pub forwarded: OptionalRow<ForwardedCallSnapshot>,
    /// The shape determined by the argument of a builtin that only saw one shape.
    pub argument_shape: OptionalRow<ArgumentShapeSnapshot>,
    /// Which intrinsic `target` is, if it is one the compiler knows.
    pub target_intrinsic: Option<Intrinsic>,
    /// The callee a site that saw several callees called last, as far as
    /// its call cache knows it, with the intrinsic it is, if it is one the
    /// compiler knows and `target` is another function.
    pub last_intrinsic: Option<(CellId, Intrinsic)>,
    /// Which builtin function `target` is, if it is one.
    pub target_builtin: Option<Builtin>,
    /// `target`, if JIT code can inline its constructs.
    pub construct: Option<ConstructTarget>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgumentShapeSnapshot {
    OwnKeys(OwnKeysSnapshot),
    /// A constant string key tested by a call. A missing property
    /// has no enumerable bit.
    OwnProperty {
        shape: CellId,
        key: u64,
        enumerable: Option<bool>,
    },
    /// The prototype has already been used with Object.create, so the
    /// transition to this empty shape needs no further bookkeeping.
    Create {
        prototype: Option<CellId>,
        shape: CellId,
    },
}

/// The named properties a builtin enumerates on an object of this non-dictionary shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnKeysSnapshot {
    pub shape: CellId,
    pub count: i32,
    /// A shared ValueStorage containing the keys in enumeration order.
    pub storage: Option<CellId>,
    /// Individual strings and symbols for key lists or the keys of entry pairs.
    pub keys: List<u64>,
    /// Slots whose current values have to be read, in enumeration order.
    pub values: List<OwnValueSlot>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnValueSlot {
    pub offset: u32,
    /// The shape makes the property writable, so it cannot be an accessor.
    pub holds_data: bool,
}

/// A constructor whose construct JIT code can inline: a base constructor
/// whose function object (of `function_shape`) holds `prototype` as the data
/// property at `prototype_offset`. Its construct creates `this` as a plain
/// object of `this_shape`, an empty object shape with that prototype, and
/// runs the body of the snapshot executable `executable` (with no function
/// environment).
///
/// Or a derived constructor whose super() constructs with
/// `super_constructor`. Its construct runs its body, and super() constructs
/// with its parent and the same new target, down to a base constructor,
/// which creates `this` as above.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConstructTarget {
    pub executable: u32,
    pub function_shape: CellId,
    pub prototype_offset: u32,
    pub prototype: CellId,
    pub this_shape: CellId,
    /// How many properties the new object gets room for (see
    /// `SharedFunctionInstanceData::construct_reserve()`): those of the
    /// super constructor for a derived constructor.
    pub reserve: u32,
    /// The private methods of the base constructor, in order.
    pub private_methods: List<PrivateMethodSnapshot>,
    /// The definitions of the fields of the base constructor, in order, up
    /// to the first one whose effect on `this` is not known.
    pub field_definitions: List<FieldDefinitionSnapshot>,
    pub super_constructor: Option<SuperConstructTarget>,
}

/// What the `AddPrivateMethods` instruction does for a private method or
/// accessor: it adds the property at `offset` with `value`, the function or
/// accessor `cell`, to the object, which gets `new_shape`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PrivateMethodSnapshot {
    pub offset: u32,
    pub new_shape: CellId,
    pub value: u64,
    pub cell: CellId,
}

/// What the `DefineField` instruction of a field does to a plain object of
/// `shape`: it stores the value of the field as the property at `offset`,
/// which it adds if there is a `new_shape`. Otherwise the object has the
/// property from an earlier field of the same name.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FieldDefinitionSnapshot {
    pub shape: CellId,
    pub offset: u32,
    pub new_shape: Option<CellId>,
}

/// The constructor that super() in a derived constructor
/// JIT code can inline constructs with: `function`, the [[Prototype]] of the
/// derived constructor while that has `function_shape`, whose body is the
/// snapshot executable `executable`. If `function` is `derived` itself, the
/// snapshot of its executable says what its super() constructs with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SuperConstructTarget {
    pub executable: u32,
    pub function: CellId,
    pub function_shape: CellId,
    pub derived: bool,
}

/// How a callee forwards calls to another function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forwarding {
    /// `Function.prototype.apply`, with an array-like argument list.
    Apply,
    /// `Function.prototype.call`.
    Call,
    /// A bound function.
    Bound,
    /// A proxy. The entry describes the handler's lookup of `apply`.
    Proxy(OptionalRow<PropertyCacheEntrySnapshot>),
    /// A builtin written in JavaScript, which calls its first argument back.
    /// The site's `inline_executable` is the builtin, the forwarded call's
    /// that of the callback.
    Callback,
}

/// A call site whose single callee forwarded every call the same way to the
/// same function (`target`), passing it `argument_count` arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForwardedCallSnapshot {
    pub forwarding: Forwarding,
    pub target: CellId,
    /// Which intrinsic `target` is, if it is one the compiler knows.
    pub target_intrinsic: Option<Intrinsic>,
    pub argument_count: u32,
    /// The index in `Snapshot::executables` of `target`'s executable, if it
    /// is an inlining candidate.
    pub inline_executable: Option<u32>,
    /// For bound functions that are inlining candidates or have a
    /// `native_call`: the bound `this`, as a NaN-boxed value, and where the
    /// bound arguments start in `FeedbackSnapshot::bound_arguments`, and how
    /// many there are.
    pub bound_this: u64,
    pub bound_arguments_start: u32,
    pub bound_argument_count: u32,
    /// `target`, if it is a raw native function, for calls forwarded through
    /// `Function.prototype.call`, functions bound to no arguments, and
    /// callbacks, which JIT code can make directly if it has an `entry` (see
    /// `Op::CallNative`).
    pub native_call: Option<NativeCallTarget>,
    /// For callbacks: `target`, if JIT code can call it directly.
    pub direct_call: OptionalRow<DirectCallTarget>,
}

impl ForwardedCallSnapshot {
    /// The most bound arguments a bound function can have for its calls to be
    /// inlined, as each one becomes a constant of the inlined call.
    pub const MAX_INLINED_BOUND_ARGUMENTS: usize = 64;
}

/// A call target JIT code can call directly, building its frame like the
/// interpreter's `Call` fast path does: an ECMAScript function that can be
/// called in an inline frame, and that needs no function environment or
/// one JIT code can allocate itself. Its executable and realm stay the same
/// for as long as the function lives. Code that calls it embeds
/// `function.function` (`function.shared_data` for `closures`), `executable`,
/// `function.realm`, the environment in `function_fields` unless it calls
/// `closures` (and `function.global_this` if it binds `this` to it, and the
/// cells of its environment template) and must list them in
/// `CompiledCode::embedded_cells`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectCallTarget {
    pub function: InlinedFunctionSnapshot,
    pub executable: CellId,
    /// The address of the executable's entry in the JIT entry table (see
    /// `DynamicCallLayout::jit_entry_table`), which the call enters.
    pub entry: u64,
    pub registers_and_locals_count: u32,
    /// Where the arguments start in the function's frames.
    pub registers_and_locals_and_constants_count: u32,
    pub function_fields: FunctionFrameFields,
    /// The function environment each call gets, if it needs one: an index
    /// into the calling executable's `ExecutableSnapshot::environment_templates`.
    /// The call's frame has it as its lexical and variable environment.
    pub environment: Option<u32>,
    /// Whether the site called other closures of `function` too: functions
    /// with its code (its `shared_data`), but their own environments, which
    /// the call reads from the callee instead of `function_fields`. Only
    /// targets without an `environment` of their own have closures.
    pub closures: bool,
}

/// A `DeclarativeEnvironment` for `CreateLexicalEnvironment`, `CreateVariableEnvironment` or
/// `CreateFunctionEnvironment`. The last one makes a `FunctionEnvironment` if it binds a this value.
/// The words include the initial values.
/// The parent and pointer into the cell are supplied at allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LexicalEnvironmentTemplateSnapshot {
    pub allocator: u64,
    pub cell_size: u32,
    pub words: List<u64>,
    pub slots: List<CellSlot>,
    /// Start of binding values within the cell, or zero when it has none.
    pub inline_values_offset: u32,
    pub binding_values_offset: u32,
    pub outer_offset: u32,
    pub shape: Option<CellId>,
    /// For a `FunctionEnvironment`, whose function and `this` value are supplied at allocation too.
    pub function_fields: Option<FunctionEnvironmentFields>,
}

/// Where a `FunctionEnvironment` has the fields that differ between calls. Its template has no new target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FunctionEnvironmentFields {
    pub this_value_offset: u32,
    pub function_object_offset: u32,
}

/// A `FunctionEnvironment` or `DeclarativeEnvironment` like the ones calls of a function get (see
/// `ECMAScriptFunctionObject::inline_call_environment()`), with its final
/// shape and room for its binding values in the cell, as JIT code allocates
/// it: from the local free list at `allocator` (like
/// `ObjectSizeClass::allocator`), with `words` (the cell's bytes), then the
/// pointer to its binding values at `binding_values_offset`, and the `this` value
/// the call binds at `this_value_offset` if `binds_this`. The words include the initial values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnvironmentTemplateSnapshot {
    pub allocator: u64,
    pub cell_size: u32,
    pub words: List<u64>,
    pub slots: List<CellSlot>,
    /// Start of binding values within the cell, or zero when it has none.
    pub inline_values_offset: u32,
    pub binding_values_offset: u32,
    pub binds_this: bool,
    pub this_value_offset: u32,
    /// The cells `words` refer to besides the function, which code that
    /// allocates the environment embeds: its shape and outer environment.
    pub cells: List<CellId>,
}

/// The words of an ECMAScript function's `[[ScriptOrModule]]` and
/// `[[Environment]]`. Its frames start with the latter, and code inlined
/// into a frame runs with the frame function's `[[ScriptOrModule]]`. They
/// stay the same for the function's lifetime, and what they point to lives
/// as long as the function.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FunctionFrameFields {
    /// The `ScriptOrModuleSlot` word, plain bits: scripts and modules never move.
    pub script_or_module: u64,
    pub environment: CellId,
}

impl FunctionFrameFields {
    /// Whether the functions have the same `[[ScriptOrModule]]`.
    pub fn has_script_or_module_of(&self, other: &FunctionFrameFields) -> bool {
        self.script_or_module == other.script_or_module
    }
}

/// A native function that JIT code calls directly, in the lightweight
/// frame the interpreter's call fast path builds for raw native functions.
/// Capturing native functions use an entry that reads the function from that frame.
/// At a construct site, the entry is one that reads the function from that
/// frame and constructs it with itself as the new target.
/// The compiled code must list `function` and `realm` in
/// `CompiledCode::embedded_cells`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeCallTarget {
    pub function: CellId,
    /// The function's realm, the frame's realm.
    pub realm: CellId,
    /// `ThrowCompletionOr<Value> (*)(VM&)`: the native function, or None
    /// where native functions do not return their completion in two
    /// registers, and JIT code leaves calls of them to the runtime.
    pub entry: Option<core::num::NonZeroU64>,
    /// A field the embedder can read without running the native function.
    pub direct_getter: Option<&'static DirectGetter>,
    /// The member of a host interface whose native function this is, if the embedder gave it an entry: JIT code
    /// checks the `this` value as the member says and calls the entry in the frame of the native function, which
    /// it calls for other `this` values.
    pub host_member: Option<&'static HostMember>,
}

pub use libjs_abi::host_member::HostMember;

pub use libjs_abi::direct_getter::{
    ClassIdRange, DirectGetter, DirectGetterClass, DirectGetterField, FieldKind, WrapperLink, WrapperOffsets,
};

pub fn direct_getter_repr(value: FieldKind) -> crate::code::Repr {
    use crate::code::Repr;
    match value {
        FieldKind::Pointer | FieldKind::CompressedPointer => Repr::Tagged,
        FieldKind::Float32 | FieldKind::Float64 => Repr::Float64,
        FieldKind::Flag | FieldKind::HasCompressedPointer => Repr::Bool,
        FieldKind::Int16
        | FieldKind::Int32
        | FieldKind::Uint8
        | FieldKind::Uint16
        | FieldKind::Uint32
        | FieldKind::IndexedLength => Repr::Int32,
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyedFeedbackSnapshot {
    /// `KeyedFeedback::Bits`.
    pub bits: u32,
}

/// Which tier a property lookup cache is in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PropertyCacheKind {
    #[default]
    Empty,
    Monomorphic,
    /// Up to four shapes, most recently used first.
    Polymorphic,
    /// Too many shapes or keys. The site keeps only its most recent entry.
    Megamorphic,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PropertyCacheSnapshot {
    pub kind: PropertyCacheKind,
    /// Whether the cache is megamorphic and has the property for primitives.
    pub megamorphic_for_primitives: bool,
    /// The non-empty entries.
    pub entries: List<PropertyCacheEntrySnapshot>,
    /// The result of a watched lookup for one kind of primitive, if known.
    pub primitive_property: Option<PrimitivePropertySnapshot>,
    /// How the only proxies the cache saw get the property, if it saw nothing else.
    pub proxy_get: OptionalRow<ProxyGetSnapshot>,
}

/// A `GetById` that saw only proxies can call a `get` trap or read directly from the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProxyGetSnapshot {
    pub shape: CellId,
    /// The handler's lookup of `get`.
    pub handler: PropertyCacheEntrySnapshot,
    pub kind: ProxyGetKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyGetKind {
    Forward(PropertyCacheEntrySnapshot),
    Trap {
        trap: DirectCallTarget,
        /// The property's key, a string value, and its cell.
        key: u64,
        key_cell: CellId,
    },
}

/// The primitives for which compiled code can know the result of a named property lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrimitiveReceiver {
    String,
    Number,
    Boolean,
    Symbol,
    BigInt,
}

/// A constant result of GetById on a primitive, usually a method on its prototype.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrimitivePropertySnapshot {
    pub receiver: PrimitiveReceiver,
    pub result: CellId,
    /// Which intrinsic `result` is, if it is one the compiler knows.
    pub intrinsic: Option<Intrinsic>,
    /// The watchpoint set of the slot holding the property.
    pub watchpoint: CellId,
    /// For an inherited getter, the validity of the chain starting with the primitive's prototype.
    pub prototype_chain: Option<CellId>,
}

/// `PropertyLookupCache::Entry::Type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropertyCacheEntryType {
    AddOwnProperty,
    ChangeOwnProperty,
    GetOwnProperty,
    ChangePropertyInPrototypeChain,
    GetPropertyInPrototypeChain,
    GetMissingProperty,
}

/// One `PropertyLookupCache::Entry`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PropertyCacheEntrySnapshot {
    pub entry_type: PropertyCacheEntryType,
    pub property_offset: u32,
    pub shape_dictionary_generation: u32,
    /// Whether `shape` is a dictionary shape, whose dictionary generation
    /// changes when its properties change in place. Only those need their
    /// generation checked. A shape never becomes a dictionary after creation.
    pub shape_is_dictionary: bool,
    /// Whether `shape` was stable (see `Dependency::StableShape`).
    pub shape_is_stable: bool,
    pub writes_data_property: bool,
    pub new_shape: Option<CellId>,
    pub shape: Option<CellId>,
    pub prototype: Option<CellId>,
    pub prototype_chain_validity: Option<CellId>,
    /// Whether `prototype_chain_validity` was still valid, so that code may
    /// depend on it staying valid instead of checking it.
    pub prototype_chain_valid: bool,
    /// The key of the property the entry describes, for the caches of keyed
    /// accesses (`GetByValue`, `PutByValue`), whose entries are each for one
    /// (shape, key) pair: the entry only applies when the access's key operand
    /// is this exact string or symbol cell (keys are matched by identity, never
    /// by contents). For the caches of private accesses (`GetPrivateById`,
    /// `PutPrivateById`), the private environment the access must run with.
    /// `None` for the caches of named accesses (`GetById` and friends), whose
    /// instruction determines the property. Array index keys never have
    /// entries; they use the elements fast paths.
    pub key: Option<CellId>,
    /// `key` as the encoded (NaN-boxed) JS value the access's key operand holds
    /// when the entry applies, or 0 when there is no key. Comparing the operand's
    /// 64 bits against it is the whole key check.
    pub key_value: u64,
    /// For `GetPropertyInPrototypeChain` entries: the object `prototype`
    /// held in the property when the snapshot was taken, if it held one
    /// (such as a method). Nothing invalidates the entry when the property
    /// is assigned another value, so code that relies on it checks it.
    pub prototype_property: Option<CellId>,
    /// Which intrinsic `prototype_property` is, if it is one the compiler
    /// knows.
    pub prototype_property_intrinsic: Option<Intrinsic>,
    /// The executable of `prototype_property` as an inlining candidate, if
    /// it is a function JIT code may inline: code that calls the property's
    /// value as a constant can inline the call without feedback for it.
    pub prototype_property_inline_executable: Option<u32>,
    /// `prototype_property`, if it is a function JIT code can call directly
    /// whose calls need no function environment: code that calls the
    /// property's value as a constant can call it directly without feedback
    /// for it.
    pub prototype_property_direct_call: OptionalRow<DirectCallTarget>,
    /// The `WatchpointSet` cell that stays valid while `prototype` keeps
    /// `prototype_property`, or an accessor with `accessor_function`, in the
    /// property and its shape (see `Shape::watch_slot_for_replacements()` in
    /// the runtime), if there is one: code that depends on it takes the
    /// property or the function as a constant without checking it.
    pub prototype_property_watchpoint: Option<CellId>,
    /// The function of the accessor the access calls: for `GetPropertyInPrototypeChain` entries, the getter of the
    /// accessor `prototype` held in the property when the snapshot was
    /// taken, for `ChangePropertyInPrototypeChain` entries its setter, and
    /// for `GetOwnProperty` entries the getter of the accessor the property
    /// held when the interpreter last called it.
    pub accessor_function: Option<AccessorFunctionSnapshot>,
    /// Whether the receiver's own property is writable in its shape: only
    /// data properties are, so loads and stores of it need not check for an
    /// accessor while the object keeps the shape. Always false for
    /// properties of prototypes.
    pub property_holds_data: bool,
    /// Whether the property held an accessor: for `GetOwnProperty` entries
    /// when the interpreter last called its getter, and for entries of a
    /// prototype when the snapshot was taken. Loads of the property as data
    /// would exit.
    pub holds_accessor: bool,
}

/// The getter or setter of an accessor property that accesses call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccessorFunctionSnapshot {
    pub function: CellId,
    /// Whether other getter functions have been seen at this offset of this shape.
    pub saw_different_getters: bool,
    /// Which intrinsic the function is, if it is one the compiler knows.
    pub intrinsic: Option<Intrinsic>,
    /// The index in `Snapshot::executables` of the function's executable,
    /// if it is an inlining candidate.
    pub inline_executable: Option<u32>,
    /// The function as a raw native function that JIT code may call
    /// directly, if it is one.
    pub native: Option<NativeCallTarget>,
    /// The function as an ECMAScript function that JIT code may call
    /// directly, if it is one that needs no function environment.
    pub direct_call: OptionalRow<DirectCallTarget>,
}

// NB: Positions and ends past the end of the string clamp to its length, like the ones absent arguments stand for.
const START: HelperOperand = HelperOperand::Int32 { absent: Some(0) };
const END: HelperOperand = HelperOperand::Int32 { absent: Some(i32::MAX) };

/// The `&'static HelperCall` of a `helper(...)` row of `intrinsics!`: `receiver; [arguments] => result`, as kinds of
/// `HelperOperand` and `HelperResult`, then the locations the helper reads and writes, if it reads or writes any, and
/// the facts about the builtin that hold (the `bool` fields of `HelperCall`).
macro_rules! helper {
    ($receiver:expr; [$($argument:expr),*] => $result:ident
        $(, reads($($read:ident)|+))? $(, writes($($write:ident)|+))? $(, facts($($fact:ident),+))? $(,)?) => {
        const {
            use HelperOperand::*;
            &{
                let call = HelperCall {
                    receiver: $receiver,
                    arguments: &[$($argument),*],
                    result: HelperResult::$result,
                    reads: Locations::NONE$($(.union(Locations::$read))+)?,
                    writes: Locations::NONE$($(.union(Locations::$write))+)?,
                    extra_arguments_are_observable: false,
                    declines_for_whole_kinds: false,
                    reads_stack_frames: false,
                };
                $($(let call = HelperCall { $fact: true, ..call };)+)?
                call
            }
        }
    };
}

/// Defines `Intrinsic` with a row per builtin: its doc, its variant, and what JIT code knows about it. A row is
/// `Variant;` for a builtin that the builder builds by itself, `Variant: helper(...);` for one that JIT code calls
/// through its runtime helper (see `helper!`), `Variant: like(Other);` for one whose helper call is that of the row
/// `Other`, and `Variant: returns_this;` for one that returns its `this` value.
macro_rules! intrinsics {
    (@helper_call) => { None };
    (@helper_call returns_this) => { None };
    (@helper_call helper($($row:tt)*)) => { Some(helper!($($row)*)) };
    (@helper_call like($other:ident)) => { Intrinsic::$other.helper_call() };
    (@returns_this returns_this) => { true };
    (@returns_this $($kind:tt)*) => { false };
    ($($(#[$attribute:meta])* $variant:ident $(($payload:ty))? $(: $kind:ident $(($($row:tt)*))?)?;)*) => {
        /// Built-in functions the compiler recognizes.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Intrinsic {
            $($(#[$attribute])* $variant $(($payload))?,)*
        }

        impl Intrinsic {
            /// How JIT code calls the builtin through its runtime helper, if it does.
            pub const fn helper_call(self) -> Option<&'static HelperCall> {
                match self {
                    $(Intrinsic::$variant { .. } => intrinsics!(@helper_call $($kind $(($($row)*))?)?),)*
                }
            }

            /// Whether the builtin returns its `this` value, for `this` values of a kind at least: any value for
            /// `ReturnsThisValue`, objects for `Object.prototype.valueOf`, and the primitives of their kind for the
            /// `valueOf` of `Number.prototype`, `Boolean.prototype` and `String.prototype`, which take other steps
            /// for wrapper objects and throw for other values.
            pub fn returns_this_value(self) -> bool {
                match self {
                    $(Intrinsic::$variant { .. } => intrinsics!(@returns_this $($kind)?),)*
                }
            }
        }
    };
}

intrinsics! {
    /// `Function.prototype.apply`.
    FunctionPrototypeApply;
    /// `Function.prototype.call`.
    FunctionPrototypeCall;
    /// `Function.prototype.bind`.
    // NB: The helper declines where binding may run other code. The
    //     first bound function of a realm makes the shape of bound
    //     functions, and one of a target with another prototype than
    //     %Function.prototype% the shape of functions with it (see
    //     `ObjectCreate`).
    FunctionPrototypeBind: helper(Value; [OptionalValue, Values] => Value, reads(NAMED), writes(SHAPES));
    /// `Function.prototype.toString`.
    // NB: The helper declines for values that are no functions, for
    //     which the builtin throws. The source text of a function
    //     never changes.
    FunctionPrototypeToString: helper(Value; [] => Value);
    /// `Reflect.apply`.
    ReflectApply;
    /// `Reflect.construct`.
    ReflectConstruct;
    /// `Array.isArray`.
    ArrayIsArray;
    /// `Array.of`.
    ArrayOf;
    /// `BigInt`, the function, called.
    // NB: The helper declines for values whose ToPrimitive may run code, and for those that NumberToBigInt
    //     or ToBigInt throw for or parse. Only calls use it: constructs of BigInt throw.
    BigIntConstructor: helper(Value; [Value] => Value);
    /// `BigInt.asIntN`.
    // NB: The helpers decline for negative numbers of bits, which ToIndex throws for, for values that are no
    //     BigInts, whose ToBigInt may run code, throw or parse, and for results larger than a BigInt can be.
    BigIntAsIntN: helper(Value; [Int32 { absent: None }, Value] => Value);
    /// `BigInt.asUintN`.
    BigIntAsUintN: like(BigIntAsIntN);
    /// `Array.prototype.concat` with one argument.
    ArrayPrototypeConcat: helper(
        Value; [Value] => Value,
        reads(NAMED | ELEMENTS_AND_COUNTS),
        writes(SHAPES),
        facts(extra_arguments_are_observable),
    );
    /// `Array.prototype.push`.
    ArrayPrototypePush;
    /// `Array.prototype.includes`.
    // NB: Searching an array with holes also depends on the prototypes having no indexed properties.
    ArrayPrototypeIncludes: helper(Value; [Value, Int32 { absent: Some(0) }] => Value, reads(SHAPES | ELEMENTS_AND_COUNTS));
    /// `Array.prototype.indexOf`.
    ArrayPrototypeIndexOf: like(ArrayPrototypeIncludes);
    /// `Array.prototype.join`.
    // NB: The helper checks that reading and converting the elements runs no code.
    ArrayPrototypeJoin: helper(Value; [OptionalValue] => Value, reads(NAMED | ELEMENTS_AND_COUNTS));
    /// `Array.prototype.pop`.
    ArrayPrototypePop;
    /// `Array.prototype.shift`.
    ArrayPrototypeShift: helper(Value; [] => Value, reads(ELEMENTS_AND_COUNTS | SHAPES), writes(ELEMENTS_AND_COUNTS));
    /// `Array.prototype.slice`.
    // NB: The helper checks the array shape, storage and species. It declines for
    //     lengths above i32::MAX, which stands for an absent end.
    ArrayPrototypeSlice: helper(
        Value; [START, Int32 { absent: Some(i32::MAX) }] => Value,
        reads(NAMED | ELEMENTS_AND_COUNTS),
    );
    /// `Array.prototype.splice`.
    ArrayPrototypeSplice;
    /// `Array.prototype.unshift` with one argument.
    // NB: The helper declines for receivers whose Sets of elements and length may be observable or throw.
    ArrayPrototypeUnshift: helper(
        Value; [Value] => Value,
        reads(SHAPES | ELEMENTS_AND_COUNTS),
        writes(ELEMENTS_AND_COUNTS),
        facts(extra_arguments_are_observable),
    );
    /// `Array.prototype.reverse`.
    // NB: The helper reverses the elements in place if all reads, writes and deletes are unobservable.
    ArrayPrototypeReverse: helper(Value; [] => Value, reads(SHAPES | ELEMENTS_AND_COUNTS), writes(ELEMENTS));
    /// `ArraySpeciesCreate(originalArray, length)` of the builtins written
    /// in JavaScript, like `Array.prototype.map`.
    // NB: The helper asks whether @@species is unchanged. The first
    //     time a realm finds out, it makes the shape of %Array% a
    //     prototype shape to watch it.
    // NB: The helper asks whether @@species is unchanged, whose first
    //     watch writes shapes, like `ArrayPrototypeConcat`. It looks
    //     for an own `constructor` of the array.
    ArraySpeciesCreate: helper(
        Value; [Value, Int32 { absent: None }] => Value, reads(NAMED), writes(SHAPES), facts(declines_for_whole_kinds)
    );
    /// `Object.is`.
    ObjectIs: helper(Value; [Value, Value] => Bool);
    /// `Object.keys`.
    ObjectKeys: helper(Value; [Value] => Value, reads(SHAPES | ELEMENTS_AND_COUNTS | TYPED_ARRAY_STORAGE));
    /// `Object.keys` when only the length of the result is needed.
    ObjectKeysLength: helper(Value; [Value] => Int32, reads(SHAPES | ELEMENTS_AND_COUNTS | TYPED_ARRAY_STORAGE));
    ObjectGetOwnPropertyNamesLength: like(ObjectKeysLength);
    ObjectGetOwnPropertySymbolsLength: like(ObjectKeysLength);
    ReflectOwnKeysLength: like(ObjectKeysLength);
    // NB: Skipping the property reads of values and entries requires checking the slots for accessors.
    ObjectValuesLength: helper(Value; [Value] => Int32, reads(NAMED | ELEMENTS_AND_COUNTS | TYPED_ARRAY_STORAGE));
    /// `Object.values`.
    // NB: The helpers decline where ToObject throws or reading the
    //     properties could run code, such as getters or proxy traps.
    ObjectValues: helper(Value; [Value] => Value, reads(NAMED | ELEMENTS_AND_COUNTS | TYPED_ARRAY_STORAGE | BUFFER_BYTES));
    /// `Object.entries`.
    ObjectEntries: like(ObjectValues);
    /// `Object.fromEntries`. Making the result can create transitions and
    /// consuming a Map or Set iterator can leave it done.
    ObjectFromEntries: helper(
        Value; [Value] => Value,
        reads(NAMED | ELEMENTS_AND_COUNTS | COLLECTIONS | ITERATORS),
        writes(SHAPES | ITERATORS), facts(declines_for_whole_kinds)
    );
    /// `Object.getPrototypeOf`. Code can return the wrapper prototype for primitives.
    GetPrototypeOf: helper(Value; [Value] => Lookup, reads(SHAPES));
    /// `Reflect.getPrototypeOf` throws for primitives.
    ReflectGetPrototypeOf: like(GetPrototypeOf);
    /// `Object.create`.
    // NB: The first object that inherits from an object makes the
    //     shape of that object a prototype shape, and the transition
    //     to the shape of objects with that prototype leaves the
    //     realm's empty object shape unstable.
    //     An optional descriptor map contributes named and indexed reads.
    ObjectCreate: helper(
        Value; [Value, OptionalValue] => Value, reads(NAMED | ELEMENTS_AND_COUNTS), writes(SHAPES), facts(declines_for_whole_kinds)
    );
    /// `Object.defineProperties`. The helper only adds properties to empty ordinary objects.
    ObjectDefineProperties: helper(
        Value; [Value, Value] => Value, reads(NAMED | ELEMENTS_AND_COUNTS),
        writes(NAMED | ELEMENTS_AND_COUNTS), facts(declines_for_whole_kinds)
    );
    /// `Object.assign`.
    // NB: The helper declines where the target does not take all
    //     properties of a source in one go. The builtin then copies
    //     the sources before that one again, which nothing can
    //     observe: no code ran since. Copying changes the shape of
    //     the target without a transition, and keeps a copy plan,
    //     with the shapes it makes, on the shape of the source.
    ObjectAssign: helper(
        Value; [Value, Values] => Value,
        reads(NAMED | ELEMENTS_AND_COUNTS | TYPED_ARRAY_STORAGE | BUFFER_BYTES),
        writes(NAMED | ELEMENTS_AND_COUNTS),
        facts(declines_for_whole_kinds),
    );
    /// `Object.getOwnPropertyNames`.
    ObjectGetOwnPropertyNames: like(ObjectKeys);
    /// `Object.getOwnPropertySymbols`.
    ObjectGetOwnPropertySymbols: like(ObjectGetOwnPropertyNames);
    /// `Object.getOwnPropertyDescriptors`.
    // NB: Making the result can create transitions from existing shapes.
    ObjectGetOwnPropertyDescriptors: helper(
        Value; [Value] => Value,
        reads(NAMED | ELEMENTS_AND_COUNTS | TYPED_ARRAY_STORAGE | BUFFER_BYTES),
        writes(SHAPES), facts(declines_for_whole_kinds)
    );
    /// `Object.getOwnPropertyDescriptor`.
    // NB: As well as ordinary properties this reads array lengths, string
    //     indices and elements of unshared typed arrays.
    ObjectGetOwnPropertyDescriptor: helper(
        Value; [Value, Value] => Value,
        reads(NAMED | ELEMENTS_AND_COUNTS | TYPED_ARRAY_STORAGE | BUFFER_BYTES),
        facts(declines_for_whole_kinds)
    );
    /// `Object.defineProperty`.
    // NB: The helpers decline, before they define anything, where the
    //     fields of the attributes are not data properties of
    //     objects with the ordinary lookups, or the target lacks the
    //     ordinary internal methods for the key. An indexed definition
    //     can change the storage kind, attributes and array length.
    ObjectDefineProperty: helper(
        Value; [Value, Value, Value] => Value,
        reads(NAMED | ELEMENTS_AND_COUNTS), writes(NAMED | ELEMENTS_AND_COUNTS)
    );
    /// `Reflect.defineProperty`.
    ReflectDefineProperty: like(ObjectDefineProperty);
    /// `Object.prototype.hasOwnProperty`.
    ObjectPrototypeHasOwnProperty;
    /// `Object.prototype.propertyIsEnumerable`.
    ObjectPrototypePropertyIsEnumerable;
    /// `Object.prototype.isPrototypeOf`.
    ObjectPrototypeIsPrototypeOf;
    /// `Object.prototype.__defineGetter__`.
    // NB: Defining an accessor can change a slot or move indexed properties to a dictionary.
    ObjectPrototypeDefineGetter: helper(
        Value; [Value, Value] => Value,
        reads(NAMED | ELEMENTS_AND_COUNTS), writes(NAMED | ELEMENTS_AND_COUNTS), facts(declines_for_whole_kinds)
    );
    /// `Object.prototype.__defineSetter__`.
    ObjectPrototypeDefineSetter: like(ObjectPrototypeDefineGetter);
    /// `Object.prototype.__lookupGetter__`.
    // NB: The lookup reads slots along an ordinary prototype chain without invoking accessors.
    ObjectPrototypeLookupGetter: helper(
        Value; [Value] => Value, reads(NAMED | ELEMENTS_AND_COUNTS), facts(declines_for_whole_kinds)
    );
    /// `Object.prototype.__lookupSetter__`.
    ObjectPrototypeLookupSetter: like(ObjectPrototypeLookupGetter);
    /// The getter of `Object.prototype.__proto__`.
    // NB: Like `GetPrototypeOf`, of the `this` value, for which the
    //     getter converts primitives to objects.
    ObjectPrototypeProtoGetter: helper(Value; [] => Lookup, reads(SHAPES));
    /// The setter of `Object.prototype.__proto__`.
    // NB: Setting a prototype can change the shapes of both objects and reify properties
    //     on the new prototype. The ordinary operation makes no changes on failure.
    ObjectPrototypeProtoSetter: helper(Value; [Value] => Value, reads(NAMED), writes(NAMED), facts(declines_for_whole_kinds));
    /// `Object.setPrototypeOf`.
    ObjectSetPrototypeOf: helper(Value; [Value, Value] => Value, reads(NAMED), writes(NAMED), facts(declines_for_whole_kinds));
    /// `Object.prototype.toString`.
    // NB: The helper gives what the special property cache of the
    //     shape of an object knows the builtin gives, which depends on
    //     the shapes and the @@toStringTag properties along its
    //     prototype chain. For primitives it reads the cache of the
    //     wrapper shape or returns the strings for undefined and null.
    ObjectPrototypeToString: helper(Value; [] => Lookup, reads(NAMED));
    /// `Object.prototype.toLocaleString` with a known builtin `toString` and result.
    ObjectPrototypeToLocaleString: like(ObjectPrototypeToString);
    /// `Object.hasOwn`.
    ObjectHasOwn;
    /// `Reflect.has`.
    ReflectHas;
    /// `Reflect.ownKeys`.
    ReflectOwnKeys: like(ObjectGetOwnPropertyNames);
    /// `Reflect.get`.
    // NB: The helper looks up string keys in the VM's keyed property
    //     lookup cache, and declines where it misses and for values
    //     that are no data properties, whose getters are code. It
    //     reads the elements of indices, also of strings that are
    //     array indices, where indexed storage alone decides what a
    //     keyed get gives, and the length of arrays. A data property
    //     has its value whatever the receiver is.
    ReflectGet: helper(Value; [Value, Value] => Lookup, reads(NAMED | ELEMENTS_AND_COUNTS));
    /// `Error.isError`.
    // NB: Whether an object is an error never changes, so the helper
    //     reads nothing and never declines.
    ErrorIsError: helper(Value; [Value] => Lookup);
    /// `Object.isExtensible`.
    ObjectIsExtensible;
    /// `Reflect.isExtensible`.
    ReflectIsExtensible;
    /// `Object.freeze`.
    // NB: Decline before any changes for objects that may run code. A successful call can
    //     replace the shape, change indexed attributes and make an array's length read-only.
    ObjectFreeze: helper(Value; [Value] => Value, reads(NAMED | ELEMENTS_AND_COUNTS), writes(NAMED | ELEMENTS_AND_COUNTS));
    /// `Object.seal`.
    ObjectSeal: like(ObjectFreeze);
    /// `Object.preventExtensions`.
    ObjectPreventExtensions: helper(Value; [Value] => Value, reads(SHAPES), writes(SHAPES));
    /// `Object.isFrozen`.
    // NB: The helpers read extensibility, named and indexed attributes and array length writability.
    ObjectIsFrozen: helper(Value; [Value] => Lookup, reads(NAMED | ELEMENTS_AND_COUNTS));
    /// `Object.isSealed`.
    ObjectIsSealed: like(ObjectIsFrozen);
    /// `String.fromCharCode`.
    StringFromCharCode;
    /// `String.fromCodePoint`.
    StringFromCodePoint;
    /// `String`, the constructor, called as a function.
    StringConstructor;
    /// `new String(string)` of a string: the String object of the string,
    /// as the String constructor (the `this` value) makes it in its realm,
    /// being its own NewTarget. No call site names it.
    // NB: The helper never declines. The shape of %String.prototype% is a
    //     prototype shape from the start (see `realm_watchpoints::arm()`).
    NewStringObject: helper(Value; [String] => Value);
    /// `Map`, the constructor, which JIT code only constructs.
    MapConstructor;
    /// `Set`, the constructor, which JIT code only constructs.
    SetConstructor;
    /// `WeakMap`, the constructor, which JIT code only constructs.
    WeakMapConstructor;
    /// `WeakSet`, the constructor, which JIT code only constructs.
    WeakSetConstructor;
    /// `new Map()`: a new empty Map, as the Map constructor (the `this`
    /// value) makes it in its realm, being its own NewTarget. No call site
    /// names it, nor the three like it.
    // NB: The helpers never decline. The first object of a kind with
    //     a prototype makes the shape of the prototype a prototype shape.
    NewMap: helper(Value; [] => Value, writes(SHAPES));
    /// `new Set()`, like `NewMap`.
    NewSet: like(NewMap);
    /// `new WeakMap()`, like `NewMap`.
    NewWeakMap: like(NewMap);
    /// `new WeakSet()`, like `NewMap`.
    NewWeakSet: like(NewMap);
    /// `Proxy`, the constructor, which only constructs.
    ProxyConstructor;
    /// `new Proxy(target, handler)`: the proxy that ProxyCreate makes of an
    /// object target and handler. No call site names it.
    // NB: The helper declines where the target or the handler is no
    //     object, for which ProxyCreate throws.
    NewProxy: helper(Value; [Value, Value] => Value);
    /// `Array`, the constructor, called as a function.
    ArrayConstructor;
    /// `Object`, the constructor, called as a function.
    ObjectConstructor;
    /// `Number`, the constructor, called as a function.
    NumberConstructor: helper(Value; [Value] => Value);
    /// `Number.prototype.toString`.
    NumberPrototypeToString: helper(Value; [Int32 { absent: Some(10) }] => Value);
    /// `Number.prototype.toFixed`.
    // NB: The helpers decline for `this` values that are neither
    //     numbers nor Number objects, for digit counts that are
    //     neither numbers nor undefined, whose conversion may run
    //     code, and where the builtins throw.
    NumberPrototypeToFixed: helper(Value; [OptionalValue] => Value);
    /// `Number.prototype.toPrecision`.
    NumberPrototypeToPrecision: like(NumberPrototypeToFixed);
    /// `Number.prototype.toExponential`.
    NumberPrototypeToExponential: like(NumberPrototypeToFixed);
    /// `isNaN`.
    GlobalIsNaN;
    /// `Number.isNaN`.
    NumberIsNaN;
    /// `isFinite`.
    GlobalIsFinite;
    /// `Number.isFinite`.
    NumberIsFinite;
    /// `Number.isInteger`.
    NumberIsInteger;
    /// `Number.isSafeInteger`.
    NumberIsSafeInteger;
    /// `parseInt`, which is also `Number.parseInt`.
    GlobalParseInt;
    /// Steps 2 to 16 of `parseInt(string, radix)`, of a string (the `this`
    /// value) and an int32 radix, which parse the string. No call site
    /// names it.
    // NB: Parsing makes a number, without a cell, and never declines.
    ParseIntOfString: helper(String; [Int32 { absent: Some(0) }] => Lookup);
    /// `Boolean`, the constructor, called as a function.
    BooleanConstructor;
    /// `Symbol`, called as a function (constructing it throws).
    // NB: The helper declines for descriptions that are no string or
    //     undefined, whose conversion may run code. Every call makes
    //     a new symbol.
    SymbolConstructor: helper(Value; [OptionalValue] => Value);
    /// `Symbol.prototype.toString`.
    // NB: The helper declines for `this` values that are no symbol,
    //     like Symbol objects, which the slow path unwraps.
    SymbolPrototypeToString: helper(Value; [] => Value);
    /// `RegExp`, the constructor, called as a function. Constructs of it
    /// use `NewRegExpObject`.
    // NB: Called with a string pattern, RegExp makes the RegExp
    //     object `new RegExp` makes. The helpers decline for flags
    //     that are no string or undefined, for patterns and flags the
    //     constructor throws for, and for a constructor of another
    //     realm than the code: they run in the realm of the code,
    //     where RegExpAlloc would compare NewTarget with the wrong
    //     %RegExp% for the legacy features. The first RegExp object
    //     of a realm makes the shape of RegExp objects (see
    //     `ObjectCreate`).
    RegExpConstructor: helper(Value; [String, OptionalValue] => Value, writes(SHAPES));
    /// `new RegExp(pattern, flags)` of a string pattern and string or
    /// absent flags: the RegExp object the RegExp constructor (the `this`
    /// value) makes, being its own NewTarget. No call site names it.
    NewRegExpObject: like(RegExpConstructor);
    /// The getter of `%TypedArray%.prototype.length`.
    TypedArrayPrototypeLength;
    /// `Math.max`.
    MathMax;
    /// `Math.min`.
    MathMin;
    /// `Math.imul`.
    MathImul;
    /// One code unit at a checked index when JIT code cannot read the string directly.
    StringCodeUnitAt: helper(String; [Int32 { absent: None }] => Int32);
    /// One code point starting at a checked index when JIT code cannot read the string directly.
    StringCodePointAt: like(StringCodeUnitAt);
    /// The first code point of a nonempty string, as a string.
    StringIteratorFirst: helper(String; [] => String);
    /// The one-character string of a code unit outside Latin-1.
    StringFromWideCodeUnit: helper(Int32 { absent: None }; [] => String);
    /// `String.prototype.indexOf`.
    StringPrototypeIndexOf: helper(String; [String, START] => Int32);
    /// `String.prototype.toLowerCase`.
    StringPrototypeToLowerCase: helper(String; [] => Value);
    /// `String.prototype.toUpperCase`.
    StringPrototypeToUpperCase: like(StringPrototypeToLowerCase);
    /// `String.prototype.lastIndexOf`.
    StringPrototypeLastIndexOf: helper(String; [String, END] => Int32);
    /// `String.prototype.includes`.
    StringPrototypeIncludes: helper(String; [String, START] => Bool);
    /// `String.prototype.startsWith`.
    StringPrototypeStartsWith: like(StringPrototypeIncludes);
    /// `String.prototype.endsWith`.
    StringPrototypeEndsWith: helper(String; [String, END] => Bool);
    /// `String.prototype.slice`.
    // NB: A length past the end of the string clamps to the rest of
    //     it, like the undefined length that an absent one is.
    StringPrototypeSlice: helper(String; [START, END] => String);
    /// `String.prototype.substring`.
    StringPrototypeSubstring: like(StringPrototypeSlice);
    /// `String.prototype.substr`.
    StringPrototypeSubstr: like(StringPrototypeSlice);
    StringPrototypeIsWellFormed: helper(String; [] => Bool);
    StringPrototypeToWellFormed: helper(String; [] => String);
    // NB: Decline where converting the normalization form can run code, and where the builtins throw.
    StringPrototypeNormalize: helper(String; [OptionalValue] => Value);
    StringPrototypeRepeat: helper(String; [Int32 { absent: Some(0) }] => Value);
    /// `String.prototype.trim`.
    StringPrototypeTrim: helper(String; [] => String);
    /// `String.prototype.trimStart`.
    StringPrototypeTrimStart: like(StringPrototypeTrim);
    /// `String.prototype.trimEnd`.
    StringPrototypeTrimEnd: like(StringPrototypeTrim);
    /// `String.prototype.valueOf`, and `String.prototype.toString`, which
    /// takes the same steps: returns its `this` value where it is a string.
    StringPrototypeValueOf: returns_this;
    /// `String.prototype.concat`.
    StringPrototypeConcat;
    /// `String.prototype.padStart`.
    // NB: The helpers decline for fill strings that are objects,
    //     whose conversion may run code, and for symbols and results
    //     too long for a string, which the builtins throw for.
    StringPrototypePadStart: helper(String; [Int32 { absent: None }, OptionalValue] => Value);
    /// `String.prototype.padEnd`.
    StringPrototypePadEnd: like(StringPrototypePadStart);
    /// `String.prototype.localeCompare`.
    // NB: Without locales and options, the builtin compares with the
    //     default collator of the realm. The helper declines where
    //     the realm has not made it yet: making it runs the
    //     Intl.Collator constructor, which changes shapes.
    StringPrototypeLocaleCompare: helper(String; [String] => Value, facts(extra_arguments_are_observable));
    /// `String.prototype.toLocaleLowerCase`.
    // NB: Without locales, the builtins map the case for the default
    //     locale.
    StringPrototypeToLocaleLowerCase: helper(String; [] => Value, facts(extra_arguments_are_observable));
    /// `String.prototype.toLocaleUpperCase`.
    StringPrototypeToLocaleUpperCase: like(StringPrototypeToLocaleLowerCase);
    /// `String.prototype.match`.
    // NB: The helpers take the steps of the builtins where they run
    //     no code (see the running_no_code() functions of
    //     StringPrototype): for string patterns, and RegExp objects
    //     whose symbol methods the builtins find and run without
    //     running code, which read and write their lastIndex. They
    //     decline otherwise, and where the builtins throw. Match and
    //     search make a RegExp object of a string pattern, and the
    //     first one of a realm makes the shape of RegExp objects (see
    //     `ObjectCreate`).
    StringPrototypeMatch: helper(String; [Value] => Value, reads(NAMED), writes(NAMED_SLOTS | SHAPES));
    /// `String.prototype.search`.
    StringPrototypeSearch: like(StringPrototypeMatch);
    /// `String.prototype.matchAll`.
    StringPrototypeMatchAll: helper(String; [Value] => Value, reads(NAMED), writes(NAMED_SLOTS | SHAPES));
    /// `String.prototype.replace`.
    StringPrototypeReplace: helper(String; [Value, Primitive] => Value, reads(NAMED), writes(NAMED_SLOTS));
    /// `String.prototype.replaceAll`.
    StringPrototypeReplaceAll: like(StringPrototypeReplace);
    /// `String.prototype.split`.
    StringPrototypeSplit: helper(String; [Value, OptionalValue] => Value, reads(NAMED), writes(NAMED_SLOTS));
    /// `RegExp.prototype.exec`.
    // NB: RegExpBuiltinExec reads and writes lastIndex.
    RegExpPrototypeExec: helper(Value; [String] => Value, reads(NAMED), writes(NAMED_SLOTS));
    /// `RegExp.prototype.test`.
    // NB: The helper asks whether the realm's RegExp intrinsics are
    //     unchanged. The first time a realm finds out, it makes
    //     the shape of %RegExp% a prototype shape to watch them.
    RegExpPrototypeTest: helper(Value; [String] => Value, reads(NAMED), writes(NAMED_SLOTS | SHAPES));
    /// The getter of a flag of `RegExp.prototype`, like `global`.
    // NB: The helper declines for receivers that are no RegExp object,
    //     which the getter throws for, or returns undefined for if
    //     they are %RegExp.prototype%. Only RegExp.prototype.compile,
    //     a native function, changes the flags of a RegExp object,
    //     and the lastIndex property, a named slot, with them.
    RegExpPrototypeFlag(RegExpFlag): helper(Value; [] => Lookup, reads(NAMED_SLOTS));
    /// The getter of a field of a Temporal object (see `TemporalField`), like `Temporal.PlainTime.prototype.hour`.
    // NB: The helpers decline for receivers that are no Temporal
    //     object of their kind, which the getters throw for. The
    //     fields of Temporal objects never change, so the helpers
    //     read nothing that can change.
    TemporalGetter(TemporalField): helper(Value; [] => Lookup);
    /// `RegExp.prototype[@@match]`.
    // NB: The helpers take the steps of the builtins where they run
    //     no code, on RegExp objects that have the shape they were
    //     made with and lastIndex values that are numbers, while the
    //     properties of RegExp.prototype the steps read are the
    //     builtins of the realm, and decline otherwise, also for
    //     replacements with substitutions, limits that are no number
    //     or undefined, and where the builtins throw. They read and
    //     write lastIndex.
    RegExpPrototypeSymbolMatch: helper(Value; [String] => Value, reads(NAMED), writes(NAMED_SLOTS));
    /// `RegExp.prototype[@@search]`.
    RegExpPrototypeSymbolSearch: like(RegExpPrototypeSymbolMatch);
    /// `RegExp.prototype[@@replace]`.
    RegExpPrototypeSymbolReplace: helper(Value; [String, String] => Value, reads(NAMED), writes(NAMED_SLOTS));
    /// `RegExp.prototype[@@split]`.
    RegExpPrototypeSymbolSplit: helper(Value; [String, OptionalValue] => Value, reads(NAMED), writes(NAMED_SLOTS));
    /// `RegExp.prototype[@@matchAll]`.
    // NB: The helpers take the steps of the builtins where they run
    //     no code (see `symbol_match_all_running_no_code()` and
    //     `match_all_running_no_code()` of the runtime), and decline
    //     otherwise, and where the builtins throw. They make a RegExp
    //     object and a RegExp String iterator, and the first of
    //     either in a realm makes the shape of objects with its
    //     prototype (see `ObjectCreate`).
    RegExpPrototypeSymbolMatchAll: helper(Value; [String] => Value, reads(NAMED), writes(NAMED_SLOTS | SHAPES));
    /// The lookup of a key that `Map.prototype.get` and
    /// `Map.prototype.has` both take, so that code that calls both finds
    /// the entry once.
    // NB: The helpers decline for receivers that are no collection of
    //     their kind, which the builtins throw for. They hash and
    //     compare keys without making cells. A collection of garbage
    //     drops only the entries of weak collections whose keys died,
    //     which no code can look up anymore, so a lookup stays right
    //     across allocations.
    MapLookup: helper(Value; [Value] => Entry, reads(COLLECTIONS));
    /// `Map.prototype.get`.
    MapPrototypeGet: like(MapLookup);
    /// `Map.prototype.has`.
    MapPrototypeHas: like(MapLookup);
    /// `Map.prototype.set`.
    MapPrototypeSet: helper(Value; [Value, Value] => Value, reads(COLLECTIONS), writes(COLLECTIONS));
    /// `Map.prototype.delete`.
    // NB: Like the lookups, these decline for receivers of other
    //     kinds, and the setters of weak collections also for keys
    //     that cannot be held weakly, which the builtins throw for.
    MapPrototypeDelete: helper(Value; [Value] => Value, reads(COLLECTIONS), writes(COLLECTIONS));
    /// `Set.prototype.has`.
    SetPrototypeHas: helper(Value; [Value] => Lookup, reads(COLLECTIONS));
    /// `Set.prototype.add`.
    SetPrototypeAdd: like(MapPrototypeDelete);
    /// `Set.prototype.delete`.
    SetPrototypeDelete: like(MapPrototypeDelete);
    /// The lookup of `WeakMap.prototype.get` and `WeakMap.prototype.has`.
    WeakMapLookup: like(MapLookup);
    /// `WeakMap.prototype.get`.
    WeakMapPrototypeGet: like(MapLookup);
    /// `WeakMap.prototype.has`.
    WeakMapPrototypeHas: like(MapLookup);
    /// `WeakMap.prototype.set`.
    WeakMapPrototypeSet: like(MapPrototypeSet);
    /// `WeakSet.prototype.has`.
    WeakSetPrototypeHas: like(SetPrototypeHas);
    /// `WeakSet.prototype.add`.
    WeakSetPrototypeAdd: like(MapPrototypeDelete);
    /// The getter of `Map.prototype.size`.
    // NB: The helpers decline for receivers that are no collection of
    //     their kind, which the getters throw for, and count the
    //     entries without making cells.
    MapPrototypeSize: helper(Value; [] => Lookup, reads(COLLECTIONS));
    /// The getter of `Set.prototype.size`.
    SetPrototypeSize: like(MapPrototypeSize);
    /// The getter of `%TypedArray%.prototype.byteLength`.
    // NB: The helpers decline for receivers that are no view or
    //     buffer of their kind, which the getters throw for, and
    //     ArrayBuffer.prototype.byteLength also for shared buffers.
    //     The views of growable shared buffers, whose length
    //     another thread may change, take the slow path. Lengths
    //     and offsets of views and buffers change only in calls,
    //     which write everything, and the buffer of a DataView
    //     never changes.
    TypedArrayPrototypeByteLength: helper(Value; [] => Lookup, reads(TYPED_ARRAY_STORAGE));
    /// The getter of `%TypedArray%.prototype.byteOffset`.
    TypedArrayPrototypeByteOffset: like(TypedArrayPrototypeByteLength);
    /// The getter of `DataView.prototype.buffer`.
    // NB: The buffer of a view never changes. The helpers decline for
    //     receivers that are no view of their kind, which the getters
    //     throw for.
    DataViewPrototypeBuffer: helper(Value; [] => Lookup);
    /// The getter of `DataView.prototype.byteLength`.
    DataViewPrototypeByteLength: like(TypedArrayPrototypeByteLength);
    /// The getter of `DataView.prototype.byteOffset`.
    DataViewPrototypeByteOffset: like(TypedArrayPrototypeByteLength);
    /// The getter of `ArrayBuffer.prototype.byteLength`.
    ArrayBufferPrototypeByteLength: like(TypedArrayPrototypeByteLength);
    /// The getter of `SharedArrayBuffer.prototype.byteLength`.
    // NB: The helper declines for receivers that are no
    //     SharedArrayBuffer, which the getter throws for, and for
    //     growable ones, whose length another thread may change.
    //     The length of a fixed-length one never changes.
    SharedArrayBufferPrototypeByteLength: helper(Value; [] => Lookup);
    /// The getter of `%TypedArray%.prototype.buffer`.
    TypedArrayPrototypeBuffer: like(DataViewPrototypeBuffer);
    /// The getter of `%TypedArray%.prototype[@@toStringTag]`.
    // NB: The helper never declines: the getter answers undefined
    //     for receivers that are no typed array. The name of the kind
    //     of a typed array never changes, but its string may be made
    //     on the first get.
    TypedArrayPrototypeToStringTag: helper(Value; [] => Value);
    /// `%TypedArray%.prototype.set`.
    // NB: The helper declines for receivers that are no typed array,
    //     negative offsets, and sources whose steps would run code,
    //     clone a buffer or throw (see
    //     `set_typed_array_without_running_code()`). It reads the
    //     elements of an array source.
    TypedArrayPrototypeSet: helper(
        Value; [Value, Int32 { absent: Some(0) }] => Value,
        reads(ELEMENTS_AND_COUNTS | BUFFER_BYTES | TYPED_ARRAY_STORAGE),
        writes(BUFFER_BYTES),
    );
    /// `%TypedArray%.prototype.fill`.
    // NB: The end is undefined or an int32. The helper declines for
    //     receivers that are no typed array or are out of bounds,
    //     values of another type than the elements, which the builtin
    //     converts, and ends of other types.
    TypedArrayPrototypeFill: helper(
        Value; [Value, Int32 { absent: Some(0) }, OptionalValue] => Value, reads(TYPED_ARRAY_STORAGE), writes(BUFFER_BYTES)
    );
    /// `%TypedArray%.prototype.subarray`.
    // NB: The end is undefined or an int32. The helper declines for
    //     receivers that are no typed array or are out of bounds, and
    //     where SpeciesConstructor would not find the default
    //     constructor without running code (see
    //     `subarray_without_running_code()`): it reads named
    //     properties of the receiver, its prototype and constructors.
    //     Creating the view may create a shape.
    TypedArrayPrototypeSubarray: helper(
        Value; [Int32 { absent: Some(0) }, OptionalValue] => Value, reads(NAMED | TYPED_ARRAY_STORAGE), writes(SHAPES)
    );
    /// `ArrayBuffer.isView`.
    // NB: The receiver is the ArrayBuffer constructor, which the
    //     builtin ignores. An absent argument is no view.
    ArrayBufferIsView: helper(Value; [OptionalValue] => Bool);
    /// `Promise.prototype.then`.
    // NB: The helpers decline for receivers that are no promise with
    //     the shape of new promises of the realm, where the realm does
    //     not know that SpeciesConstructor gives %Promise% (and for
    //     catch and finally, that %Promise.prototype%.then is the
    //     builtin), and for rejected promises nothing has handled, for
    //     which the builtin tells the host. The promises and the jobs
    //     they queue are in no location: only calls change them, and
    //     calls that allocate stay where they are and in their order.
    //     Absent arguments are undefined.
    PromisePrototypeThen: helper(
        Value; [OptionalValue, OptionalValue] => Value, facts(declines_for_whole_kinds, reads_stack_frames)
    );
    /// `Promise.prototype.catch`.
    PromisePrototypeCatch: helper(Value; [OptionalValue] => Value, facts(declines_for_whole_kinds, reads_stack_frames));
    /// `Promise.prototype.finally`.
    PromisePrototypeFinally: like(PromisePrototypeCatch);
    /// `Promise.resolve`.
    // NB: The receiver is the constructor, for which the helper
    //     declines unless it is %Promise% of the realm. It declines
    //     for objects whose resolution may run code (see
    //     `try_promise_resolve()`).
    PromiseResolve: helper(Value; [OptionalValue] => Value, facts(declines_for_whole_kinds));
    /// `ArrayBuffer`, the constructor, which JIT code only constructs.
    ArrayBufferConstructor;
    /// `SharedArrayBuffer`, the constructor, which JIT code only constructs.
    SharedArrayBufferConstructor;
    /// `new ArrayBuffer(length)` of the ArrayBuffer constructor (the `this`
    /// value) and an int32 length: the buffer that it constructs in its
    /// realm, being its own NewTarget. No call site names it.
    // NB: The constructor is the receiver. Its helper constructs in
    //     the constructor's realm, and declines for negative lengths,
    //     lengths too long for a buffer and buffers it cannot
    //     allocate, which the construct throws for. Creating the
    //     buffer may create a shape.
    NewArrayBuffer: helper(Value; [Int32 { absent: Some(0) }] => Value, writes(SHAPES));
    /// `new SharedArrayBuffer(length)`, like `NewArrayBuffer`.
    NewSharedArrayBuffer: like(NewArrayBuffer);
    /// The constructor of a typed array class, like `Uint8Array`.
    TypedArrayConstructor;
    /// `new T(length)` of a typed array constructor `T` (the `this` value)
    /// and an int32 length: the typed array that `T` constructs in its
    /// realm, being its own NewTarget. No call site names it.
    // NB: The constructor is the receiver. Its helper constructs
    //     in the constructor's realm, and declines for negative
    //     lengths and lengths too long for a buffer, which the
    //     construct throws for. The first array of a kind makes
    //     the shape of the prototype of the kind a prototype shape.
    NewTypedArray: helper(Value; [Int32 { absent: Some(0) }] => Value, writes(SHAPES));
    /// `DataView.prototype.getFloat16`, of a byte index and a byte order
    /// (see `GraphBuilder::build_data_view_access()`).
    // NB: The calls pass the byte index and the byte order (not
    //     zero for little-endian) as int32 values. The helpers
    //     decline for receivers that are no DataView, negative
    //     indices and accesses out of bounds, which the builtins
    //     throw for.
    DataViewPrototypeGetFloat16: helper(
        Value; [Int32 { absent: Some(0) }, Int32 { absent: Some(0) }] => Value, reads(BUFFER_BYTES | TYPED_ARRAY_STORAGE)
    );
    /// `DataView.prototype.getBigInt64`, like `DataViewPrototypeGetFloat16`.
    DataViewPrototypeGetBigInt64: like(DataViewPrototypeGetFloat16);
    /// `DataView.prototype.getBigUint64`, like `DataViewPrototypeGetFloat16`.
    DataViewPrototypeGetBigUint64: like(DataViewPrototypeGetFloat16);
    /// `DataView.prototype.setFloat16`, of a byte index, a value and a
    /// byte order (see `GraphBuilder::build_data_view_access()`).
    // NB: Like the getters, and the setters also decline for
    //     values of other types than their elements, which the
    //     builtins convert.
    DataViewPrototypeSetFloat16: helper(
        Value; [Int32 { absent: Some(0) }, Value, Int32 { absent: Some(0) }] => Value,
        reads(TYPED_ARRAY_STORAGE),
        writes(BUFFER_BYTES),
    );
    /// `DataView.prototype.setBigInt64`, like `DataViewPrototypeSetFloat16`.
    DataViewPrototypeSetBigInt64: like(DataViewPrototypeSetFloat16);
    /// `DataView.prototype.setBigUint64`, like `DataViewPrototypeSetFloat16`.
    DataViewPrototypeSetBigUint64: like(DataViewPrototypeSetFloat16);
    /// `%RegExpStringIteratorPrototype%.next`.
    // NB: The helper declines for receivers that are no RegExp String
    //     iterator, and where RegExpExec would run code (see
    //     `RegExpStringIteratorPrototype::step()`). It reads and
    //     writes the lastIndex of the RegExp object of the iterator.
    RegExpStringIteratorPrototypeNext: helper(
        Value; [] => Value, reads(ITERATORS | NAMED), writes(ITERATORS | NAMED_SLOTS)
    );
    /// The value of a simple Array iterator step. Decline if reading
    /// the length or an element could run user code or throw.
    ArrayIteratorStep: helper(
        Value; [] => Value,
        reads(ITERATORS | NAMED | ELEMENTS_AND_COUNTS | TYPED_ARRAY_STORAGE | BUFFER_BYTES),
        writes(ITERATORS)
    );
    /// The value of a Map iterator step. Both iterator bytecodes and explicit
    /// calls to next use it. Only explicit calls build an iterator result.
    // NB: The helpers decline for receivers that are no iterator of
    //     their kind, and at the end of the iteration, which the
    //     step makes done, for the slow path to finish it.
    MapIteratorStep: helper(Value; [] => Value, reads(ITERATORS | COLLECTIONS), writes(ITERATORS));
    /// The step of a Set iterator, like `MapIteratorStep`.
    SetIteratorStep: like(MapIteratorStep);
    /// The step of a String iterator, like `MapIteratorStep`.
    StringIteratorStep: like(MapIteratorStep);
    /// `GetIterator` of a string (the `this` value) whose iterator is the
    /// String iterator that the builtin `%String.prototype%[@@iterator]`
    /// of the realm makes, with the builtin next method of the realm, which
    /// the runtime makes without calling any method. No call site names it.
    // NB: The helper declines where %String.prototype%[@@iterator]
    //     or the next method of String iterators is another
    //     function, which the runtime watches. The first iterator makes the
    //     shape of its prototype a prototype shape.
    GetStringIterator: helper(String; [] => Value, reads(NAMED), writes(SHAPES));
    /// `GetIterator` of a value (the `this` value) whose iterator is a Map
    /// iterator of the realm with the builtin next method of the realm, which
    /// the runtime gets without calling any method: a new one of a Map, or a
    /// Map iterator itself. No call site names it, nor those of Set and array
    /// iterators below.
    // NB: The helpers decline for other values, and where the
    //     iteration methods of their kind are other functions, which
    //     the runtime watches. Iterating a Map or Set makes a new
    //     iterator (see `MapPrototypeEntries`).
    GetMapIterator: helper(Value; [] => Value, reads(NAMED), writes(SHAPES));
    /// `GetIterator` of a value whose iterator is a Set iterator, like
    /// `GetMapIterator`.
    GetSetIterator: like(GetMapIterator);
    /// `GetIterator` of an array iterator, which gets itself, like
    /// `GetMapIterator`.
    GetArrayIterator: helper(Value; [] => Value, reads(NAMED));
    /// `Map.prototype.entries`, which is also `Map.prototype[@@iterator]`.
    // NB: The helpers decline for receivers the builtins throw for,
    //     and the array iterators also for primitives, which they
    //     convert to objects. The first iterator of a kind makes the
    //     shape of such iterators (see `ObjectCreate`).
    MapPrototypeEntries: helper(Value; [] => Value, reads(SHAPES), writes(SHAPES));
    /// `Map.prototype.keys`.
    MapPrototypeKeys: like(MapPrototypeEntries);
    /// `Map.prototype.values`.
    MapPrototypeValues: like(MapPrototypeEntries);
    /// `Set.prototype.values`, which is also `Set.prototype.keys` and
    /// `Set.prototype[@@iterator]`.
    SetPrototypeValues: like(MapPrototypeEntries);
    /// `Set.prototype.entries`.
    SetPrototypeEntries: like(MapPrototypeEntries);
    /// `Array.prototype.entries`.
    ArrayPrototypeEntries: like(MapPrototypeEntries);
    /// `Array.prototype.keys`.
    ArrayPrototypeKeys: like(MapPrototypeEntries);
    /// `Array.prototype.values`, which is also `Array.prototype[@@iterator]`.
    ArrayPrototypeValues: like(MapPrototypeEntries);
    /// `%TypedArray%.prototype.entries`.
    // NB: Typed arrays that are out of bounds, like those of detached
    //     buffers, are left to the builtins, which throw for them.
    TypedArrayPrototypeEntries: helper(Value; [] => Value, reads(SHAPES | TYPED_ARRAY_STORAGE), writes(SHAPES));
    /// `%TypedArray%.prototype.keys`.
    TypedArrayPrototypeKeys: like(TypedArrayPrototypeEntries);
    /// `%TypedArray%.prototype.values`, which is also
    /// `%TypedArray%.prototype[@@iterator]`.
    TypedArrayPrototypeValues: like(TypedArrayPrototypeEntries);
    /// A builtin that returns its `this` value and does nothing else:
    /// `%IteratorPrototype%[@@iterator]`,
    /// `%AsyncIteratorPrototype%[@@asyncIterator]`, and the `@@species`
    /// getter of `Array`, `ArrayBuffer`, `SharedArrayBuffer`,
    /// `%TypedArray%`, `Map`, `Set`, `Promise` and `RegExp`, which is one
    /// function.
    ReturnsThisValue: returns_this;
    /// `console.assert`, which does nothing where its condition is truthy.
    ConsoleAssert;
    /// `Object.prototype.valueOf`, which returns its `this` value where it is
    /// an object.
    ObjectPrototypeValueOf: returns_this;
    /// `Number.prototype.valueOf`, which returns its `this` value where it is
    /// a number.
    NumberPrototypeValueOf: returns_this;
    /// `Boolean.prototype.valueOf`, which returns its `this` value where it
    /// is a boolean.
    BooleanPrototypeValueOf: returns_this;
    /// `Date.now`.
    DateNow;
    /// `Date.prototype.getTime`, which is `Date.prototype.valueOf` too.
    DatePrototypeGetTime;
    /// A getter of `Date.prototype` (but `getTime`).
    DatePrototypeGetter(DateGetter);
    /// `Date.prototype.setTime`.
    // NB: The helper declines for this values that are no Date
    //     objects, which the builtin throws for, and for times that
    //     are no numbers, whose ToNumber may run code.
    DatePrototypeSetTime: helper(Value; [Value] => Value, writes(DATES));
    /// `Date.parse`.
    // NB: Parsing makes a number, without a cell, in the system time
    //     zone for strings without an offset. The helper declines for
    //     strings that do not parse, of which the builtin tells the
    //     host, which may run code.
    DateParse: helper(Value; [String] => Lookup, reads(DATES));
    /// `Date`, the constructor, constructing.
    DateConstructor;
    /// The Date object of a time value (the argument) that the Date
    /// constructor (the `this` value) makes in its realm, being its own
    /// NewTarget: the last steps of `new Date()` and `new Date(number)`.
    /// No call site names it.
    // NB: The helper never declines. The first Date object makes the shape of
    //     its prototype a prototype shape.
    NewDateObject: helper(Value; [Value] => Value, writes(SHAPES));
}

/// The flags of RegExp objects that `RegExp.prototype` has a getter for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RegExpFlag {
    HasIndices,
    Global,
    IgnoreCase,
    Multiline,
    DotAll,
    Unicode,
    UnicodeSets,
    Sticky,
}

/// The fields of Temporal objects that their prototypes have a getter for, which reads the field without computing
/// with a calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TemporalField {
    DurationYears,
    DurationMonths,
    DurationWeeks,
    DurationDays,
    DurationHours,
    DurationMinutes,
    DurationSeconds,
    DurationMilliseconds,
    DurationMicroseconds,
    DurationNanoseconds,
    InstantEpochMilliseconds,
    ZonedDateTimeEpochMilliseconds,
    PlainTimeHour,
    PlainTimeMinute,
    PlainTimeSecond,
    PlainTimeMillisecond,
    PlainTimeMicrosecond,
    PlainTimeNanosecond,
    PlainDateTimeHour,
    PlainDateTimeMinute,
    PlainDateTimeSecond,
    PlainDateTimeMillisecond,
    PlainDateTimeMicrosecond,
    PlainDateTimeNanosecond,
}

impl From<HelperOperand> for crate::code::Repr {
    fn from(operand: HelperOperand) -> Self {
        match operand {
            HelperOperand::Value
            | HelperOperand::OptionalValue
            | HelperOperand::String
            | HelperOperand::Primitive
            | HelperOperand::Values => Self::Tagged,
            HelperOperand::Int32 { .. } => Self::Int32,
        }
    }
}

impl From<HelperResult> for crate::code::Repr {
    fn from(result: HelperResult) -> Self {
        match result {
            HelperResult::Int32 => Self::Int32,
            HelperResult::Bool => Self::Bool,
            HelperResult::String | HelperResult::Value | HelperResult::Lookup | HelperResult::Entry => Self::Tagged,
        }
    }
}

/// `u64 (Intrinsic)`: the address of the runtime helper of an intrinsic
/// that has a `HelperCall`, or 0.
#[derive(Debug, Clone, Copy)]
pub struct HelperCallAddresses(pub fn(Intrinsic) -> u64);

impl Default for HelperCallAddresses {
    fn default() -> Self {
        Self(|_| 0)
    }
}

/// `u64 (OpCode)`: the address of the runtime's `u64 (VM*, u64 lhs, u64 rhs)`
/// function that applies the operator of an opcode to two BigInts, or 0.
#[derive(Debug, Clone, Copy)]
pub struct BigIntOperationAddresses(pub fn(OpCode) -> u64);

impl Default for BigIntOperationAddresses {
    fn default() -> Self {
        Self(|_| 0)
    }
}

/// `u64 (Float64Function)`: the address of the runtime's `double
/// (double...)` function that computes a `Float64Function`, or 0.
#[derive(Debug, Clone, Copy)]
pub struct Float64FunctionAddresses(pub fn(Float64Function) -> u64);

impl Default for Float64FunctionAddresses {
    fn default() -> Self {
        Self(|_| 0)
    }
}

/// The runtime helpers of intrinsics (the out of line probe of
/// `Op::ProbeHasProperty`), or 0 for those the runtime lacks. Each takes the
/// VM and the node's inputs and returns a value, or the empty value, having
/// done nothing observable, if it cannot do what it was asked to (the probe
/// then misses).
#[derive(Debug, Clone, Copy, Default)]
pub struct IntrinsicHelpers {
    /// `u64 (VM*, u64 object, u64 key)`: `Object.prototype.hasOwnProperty`
    /// called on an object with a string or symbol key, as a boolean.
    pub has_own_property: u64,
    /// `u64 (VM*, u64 object, u64 key)`: whether the property is own and enumerable.
    pub property_is_enumerable: u64,
    /// `u64 (VM*, u64 key, u64 object)`: `key in object` for a string or
    /// symbol key, as a boolean.
    pub has_property: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct SlowPath {
    pub symbol: &'static str,
    pub address: u64,
}

/// Addresses of runtime helpers, struct field offsets and value encoding
/// constants that generated code needs, as `Libraries/LibJS/Rust/src/jit/runtime_info.rs`
/// fills them in.
///
/// Every address is embedded into the code as an absolute immediate.
#[derive(Debug, Clone, Default)]
pub struct RuntimeInfo {
    /// Whether no object with the `[[IsHTMLDDA]]` internal slot exists yet,
    /// so that code may depend on that (see `Dependency::NoHtmlDdaObjects`).
    pub no_htmldda_objects: bool,
    /// Indexed by opcode. `codegen::slow_path_call()` has the calling conventions.
    pub slow_paths: &'static [Option<SlowPath>],
    pub direct_indexed_getter: Option<&'static libjs_abi::direct_getter::DirectIndexedGetter>,
    /// `i64 libjs_jit_call(VM*, ExecutionContext*, u32 pc)`: runs the call
    /// instruction at `pc` to completion, writes its result into its
    /// destination slot, and returns a slow path control word.
    /// The empty value as the list of a `CallWithArgumentArray` or of a `Call`
    /// of `Function.prototype.apply` stands for the arguments object of the
    /// frame, which the compiled code never created.
    pub jit_call: u64,
    /// `void libjs_jit_exit(VM*, ExecutionContext*, u32 exit_index, RegisterDump const*)`: the runtime finds the
    /// code through the frame's executable.
    ///
    /// Exits inside inlined code describe every frame, innermost first: the
    /// inlined callees at their pc and each caller `ResumeAfter { dst }` at
    /// its `Call` instruction. The runtime materializes the callee frames,
    /// linked to their callers like interpreter inline calls (the passed
    /// argument count and return pc come from the `Call` instruction), and
    /// the interpreter continues in the innermost frame.
    pub jit_exit: u64,
    /// How JIT code allocates plain objects itself; see `ObjectAllocationInfo`.
    pub object_allocation: ObjectAllocationInfo,
    /// How JIT code allocates rope strings itself; see `RopeAllocationInfo`.
    pub rope_allocation: RopeAllocationInfo,
    /// How JIT code allocates substrings of flat strings.
    pub substring_allocation: SubstringAllocationInfo,
    /// How JIT code allocates arrays itself; see `ArrayAllocationInfo`.
    pub array_allocation: ArrayAllocationInfo,
    /// How JIT code allocates closures itself; see `FunctionAllocationInfo`.
    pub function_allocation: FunctionAllocationInfo,
    /// `Environment* libjs_jit_create_lexical_environment(VM*, Environment* parent, Executable*, u32 layout)`: what `CreateLexicalEnvironment` (without a catch
    /// environment) creates, for JIT code that cannot allocate it itself
    /// (see `LexicalEnvironmentTemplateSnapshot`), or 0.
    pub create_lexical_environment: u64,
    /// `Environment* libjs_jit_create_function_environment(VM*, Environment* parent, u64 this_value, u32 layout)`: what
    /// `CreateFunctionEnvironment` with a `this` value creates for the running frame, for JIT code that cannot allocate
    /// it itself.
    pub create_function_environment: u64,
    /// `u64 asm_helper_strictly_equals(u64 encoded_lhs, u64 encoded_rhs)`, returning 0 or 1.
    pub strictly_equals: u64,
    /// `i32 libjs_jit_string_order(PrimitiveString*, PrimitiveString*)`, returning -1, 0 or 1.
    pub string_order: u64,
    /// `u64 libjs_jit_primitive_to_string(VM*, u64 primitive)`:
    /// `String(primitive)`, or the empty value on overflow.
    pub primitive_to_string: u64,
    pub try_await: u64,
    /// Build a string from a short ASCII storage word after a cache miss.
    pub short_string_cache_miss: u64,
    /// The runtime helpers of the intrinsics JIT code calls through them
    /// (see `Intrinsic::helper_call()`).
    pub helper_calls: HelperCallAddresses,
    /// The runtime's operators on two BigInts, which run no code and return
    /// the empty value, having done nothing observable, for other operands
    /// and where the operator throws.
    pub big_int_operations: BigIntOperationAddresses,
    /// The runtime's functions of doubles that `Op::CallFloat64Function`
    /// calls.
    pub float64_functions: Float64FunctionAddresses,
    /// `u64 libjs_jit_to_object(VM*, u64 primitive, u64 function)`: ToObject
    /// of a primitive other than undefined and null, as the builtin
    /// `function` makes it, or the empty value if that function is of
    /// another realm.
    pub to_object: u64,
    /// `u64 libjs_jit_array_create(VM*, u32 length, u64 function)`:
    /// ArrayCreate(length) as the builtin `function` (the Array constructor)
    /// makes it, or the empty value if that function is of another realm.
    pub array_create: u64,
    /// The helpers of intrinsics; see `IntrinsicHelpers`.
    pub intrinsic_helpers: IntrinsicHelpers,
    /// `u64 libjs_jit_create_arguments(VM*, ExecutionContext* frame, u32 mapped)`:
    /// creates the arguments object of `frame` from its arguments like
    /// `CreateArguments` of the given kind does, and returns it as a value.
    pub create_arguments: u64,
    /// `i64 libjs_jit_finish_direct_call(VM*, ExecutionContext* frame, u32 pc,
    /// u64 status)`: finishes a direct call (see
    /// `DirectCallTarget`) made for the `Call` instruction at `pc` of `frame`
    /// that did not return to JIT code: `status` is the `JitStatus` the
    /// callee's JIT code returned (`Resume` or `ExitInterpreter`), or
    /// `Returned` if JIT code did not enter the callee's frame, which is the
    /// running execution context. Runs the callee's frame to completion in the
    /// interpreter as needed, and returns a slow path control word for the
    /// call, whose result is in its destination slot.
    pub finish_direct_call: u64,
    /// `i64 libjs_jit_finish_async_call(VM*, ExecutionContext* frame, ExecutionContext* callee_frame, u64 value)`:
    /// finishes a call of an async function from `frame`, whose JIT code returned `value` from `callee_frame`, the
    /// frame the call stub pushed for it: the function returned the value or awaits it. Pops the callee's frame, and
    /// returns a slow path control word for the call, whose result, the function's promise, is in its destination
    /// slot.
    pub finish_async_call: u64,
    /// `PreparedConstruct libjs_jit_prepare_construct(VM*, ExecutionContext*
    /// frame, u32 pc)`: starts the `CallConstruct`, `SuperCall` or
    /// `SuperCallWithForwardedArguments` instruction at `pc` of `frame`. In
    /// two registers: the frame of an ECMAScript constructor the runtime
    /// pushed for the construct stub to enter, and the value of the construct
    /// if that frame returns something other than an object (an object, or
    /// the empty value for a derived constructor); or 0 and a slow path
    /// control word if the runtime ran the instruction to completion.
    pub prepare_construct: u64,
    /// `ConstructThis libjs_jit_construct_this(VM*, ECMAScriptFunctionObject*,
    /// u64 new_target, u32 pc)`: for a construct with the function (with
    /// `new_target`, or the empty value for the frame's new.target) whose
    /// frame the construct stub may build like a call's: in two registers
    /// its this value (an object, or the empty value for a derived
    /// constructor) and its new target. Or 0 if the stub must not build the
    /// frame, before anything observable happened, or 1 and a slow path
    /// control word if making the this value threw.
    pub construct_this: u64,
    /// `i64 libjs_jit_throw_call_stack_size_exceeded(VM*, ExecutionContext*
    /// frame, u32 pc)`: throws the error of a call with too little stack
    /// left at `pc` of `frame`.
    pub throw_call_stack_size_exceeded: u64,
    /// `i64 libjs_jit_construct_result_error(VM*, ExecutionContext* frame,
    /// u32 pc, u64 result)`: throws the error of a construct whose derived
    /// constructor's frame returned `result`, which is not an object.
    pub construct_result_error: u64,
    /// `u64 libjs_jit_proxy_get_may_report_any_value(u64 target, u64
    /// property_name)`: 1 if the `get` trap of a proxy of the object value
    /// `target` may report any value for the property, or 0. Runs no code.
    pub proxy_get_may_report_any_value: u64,
    /// `i64 libjs_jit_check_proxy_get_result(VM*, ExecutionContext* frame,
    /// u32 pc, u64 target, u64 result)`: finishes the `GetById` at `pc` of
    /// `frame`, for which JIT code called the `get` trap of a proxy of
    /// `target` that returned `result`: checks it against the target (which
    /// may run code and throw) and puts it in the destination.
    pub check_proxy_get_result: u64,
    /// `i64 libjs_jit_finish_direct_construct(VM*, ExecutionContext* frame,
    /// u32 pc, u64 status, u64 value)`: like `finish_direct_call` for a
    /// construct whose frame did not return to the construct stub, with the
    /// value from `prepare_construct`.
    pub finish_direct_construct: u64,
    /// The address of the construct stub (see
    /// `codegen::generate_construct_stub()`), or 0 if JIT code makes
    /// constructs through `jit_call`.
    pub construct_stub: u64,
    /// The address of the stub that exits dump the registers with (see `codegen::generate_register_dump_stub()`), or 0
    /// if they do that themselves.
    pub register_dump_stub: u64,
    /// Grows named storage to fit the new shape and returns its address.
    pub grow_named_storage: u64,
    /// `i64 asm_helper_handle_raw_native_exception(VM*, u64 exception)`: unwinds
    /// the frame of a raw native function that threw, and returns a slow
    /// path control word for the exception.
    pub raw_native_exception: u64,
    /// How the raw native functions that code calls give it their completion.
    pub raw_native_result: RawNativeResult,
    /// `ExecutionContext* libjs_jit_push_inlined_call_frames(VM*,
    /// ExecutionContext* frame, u32 site, u64 frame_pointer)`: pushes the
    /// frames of the inlined calls of the `SiteKind::Call` `site` of
    /// the code running `frame`, from the JIT frame at `frame_pointer`, and
    /// returns the innermost one, which runs.
    pub push_inlined_call_frames: u64,
    /// `JitResult libjs_jit_finish_inlined_direct_call(VM*,
    /// ExecutionContext* frame, u32 site, u64 frame_pointer, u64 status)`:
    /// runs the callee of a direct call at an inlined call `site` to
    /// completion. Returns its value like the callee's code would, or with
    /// another status a slow path control word like `finish_direct_call`,
    /// once it materialized the frames of the inlined calls of `site` below
    /// the callee's frame.
    pub finish_inlined_direct_call: u64,
    /// `i64 libjs_jit_inlined_raw_native_exception(VM*, ExecutionContext*
    /// frame, u32 site, u64 frame_pointer, u64 exception)`: like
    /// `raw_native_exception` for a native call at an inlined call `site`,
    /// once it materialized the frames of its inlined calls below the
    /// native function's frame.
    pub inlined_raw_native_exception: u64,
    /// `u64 libjs_jit_array_push(Array*, u64 value)`: appends `value` to the
    /// array, which `Array.prototype.push` would append it to without any
    /// observable step, growing its elements, and returns the new
    /// length as a value.
    pub array_push: u64,
    /// `u64 (VM*, u64 receiver, i32 start, i32 delete_count, Value* items,
    /// u32 item_count)`: splices a plain dense array without running code,
    /// or returns the empty value without observable effects.
    pub array_splice: u64,
    /// Like `array_splice`, but returns undefined instead of an array of the
    /// removed elements.
    pub array_splice_without_result: u64,
    /// `void libjs_jit_store_indexed_element(Object*, u32 index, u64 value)`:
    /// stores `value` at `index`, below the length of the elements of
    /// an array. This can copy shared storage or grow holey storage
    /// and change its kind. Either the index is present and writable
    /// or no indexed property can be inherited.
    pub store_indexed_element: u64,
    /// `u64 libjs_jit_slice_arguments(VM*, ExecutionContext* frame, i32 start)`:
    /// `Array.prototype.slice.call(arguments, start)` with the arguments
    /// object of `frame`, which the code never created, as an array value.
    pub slice_arguments: u64,
    /// `u64 libjs_jit_open_array_iteration(VM*, u64 iterable)`:
    /// `GetIterator` in fast array mode: the iterable, if it is an array whose
    /// iterator method is `%Array.prototype.values%` and whose iterators have
    /// the builtin `next` method; the empty value otherwise.
    pub open_array_iteration: u64,
    /// `u64 libjs_jit_open_property_iteration(VM*, u64 receiver)`: the
    /// receiver's cached key snapshot or the empty value.
    pub open_property_iteration: u64,
    /// The builtin `%ArrayIteratorPrototype%.next` of the realm of the
    /// compiled code, if `%ArrayIteratorPrototype%` holds it. Code that
    /// embeds it must list it in `CompiledCode::embedded_cells`.
    pub array_iterator_next: Option<CellId>,
    /// Likewise the builtin `%MapIteratorPrototype%.next`,
    /// `%SetIteratorPrototype%.next` and `%StringIteratorPrototype%.next`
    /// of the realm, if their prototypes hold them, and only if a
    /// `GetIterator` instruction of the snapshot got iterators of that kind
    /// (see `keyed_feedback_bits::ITERATOR_KINDS_MASK`).
    pub map_iterator_next: Option<CellId>,
    pub set_iterator_next: Option<CellId>,
    pub string_iterator_next: Option<CellId>,
    /// The watchpoint set of the realm of the compiled code that stays valid
    /// while its array iterators have no `return` method, if it was valid.
    /// Code that depends on it must list it in
    /// `CompiledCode::embedded_cells`.
    pub array_iterator_return_watchpoint_set: Option<CellId>,
    /// Likewise for String iterators when the snapshot saw string iteration.
    pub string_iterator_return_watchpoint_set: Option<CellId>,
    /// The realm's builtin string iteration methods if the snapshot saw
    /// string iteration or calls of the builtin and the watchpoint was valid.
    pub string_iteration: Option<StringIterationSnapshot>,
    /// Likewise while Maps, Sets and their iterators are iterated with its
    /// builtin iterators, and array iterators as themselves (see
    /// `maps_are_iterated_with_builtin_iterators()` and the like in the
    /// runtime), each only if a `GetIterator` instruction of the snapshot
    /// got iterators of that kind.
    pub map_iteration_watchpoint_set: Option<CellId>,
    pub set_iteration_watchpoint_set: Option<CellId>,
    pub array_iterator_iteration_watchpoint_set: Option<CellId>,
    /// The watchpoint set of the realm of the compiled code that stays valid
    /// while its `%Array.prototype%` inherits from its `%Object.prototype%`
    /// and neither has indexed properties, if they had none. Code that
    /// depends on it must list it in `CompiledCode::embedded_cells`.
    pub default_array_prototype_chain_watchpoint_set: Option<CellId>,
    /// The address of the cell of the realm of the compiled code that holds
    /// the watchpoint set that stays valid while `%ArrayIteratorPrototype%`
    /// has its builtin `next` method, if it held a valid one. Once the set
    /// fired, the realm watches the method anew with a new set the next
    /// time it asks, as long as it is the builtin one, and holds none from
    /// when it is not. Code that reads the cell must list the realm in
    /// `CompiledCode::embedded_cells`.
    pub array_iterator_next_watchpoint_set_address: Option<u64>,
    /// Likewise for the watchpoint set that stays valid while
    /// `%Array.prototype%[@@iterator]` is its `%Array.prototype.values%`.
    pub array_iterator_method_watchpoint_set_address: Option<u64>,
    /// The realm of the compiled code.
    pub realm: CellId,
    /// `%Array.prototype%` and `%Object.prototype%` of the realm of the
    /// compiled code. Code that embeds them must list them in
    /// `CompiledCode::embedded_cells`.
    pub array_prototype: CellId,
    pub object_prototype: CellId,
    /// `%Array%` of the realm of the compiled code.
    pub array_constructor: CellId,
    /// `js_heap_region_base`: cell pointers are this plus the offset bits of a cell value.
    pub heap_region_base: u64,
    /// `GC::HEAP_REGION_OFFSET_MASK`.
    pub heap_region_offset_mask: u64,
    /// LibGC's card table, one byte for each 1 << card_shift bytes of the heap region. Both are fixed
    /// for the lifetime of the code. Zero in tests that use fake cells outside LibGC.
    pub card_table: u64,
    pub card_shift: u8,
    /// `js_primitive_storage_cage_base`: the base of the primitive storage cage, which LibGC reserves once per
    /// process, and which the cached data offsets of typed arrays are relative to.
    pub primitive_storage_cage_base: u64,
    /// `GC::SHIFTED_IS_CELL_PATTERN`: the tag bits of a boxed environment.
    pub shifted_is_cell_pattern: u64,
    /// `Object::Flag::IsFunction`.
    pub object_flag_is_function: u16,
    pub offsets: RuntimeOffsets,
    pub layout: RuntimeLayout,
    pub dynamic_calls: DynamicCallLayout,
}

/// How a raw native function gives its caller its `ThrowCompletionOr<Value>`: the value or the exception, and in the
/// low byte of a second word whether it is an exception.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RawNativeResult {
    /// The function takes the VM and returns the two words in the two return registers.
    #[default]
    Registers,
    /// The function takes a pointer to the two words, which it fills in, and then the VM, by the C calling convention
    /// of the host.
    Memory,
}

/// What generic calls need to call any ECMAScript function the way the
/// interpreter's `Call` fast path does, from the function object at call
/// time. JIT code makes no such calls if `object_flag_is_ecmascript_function`
/// is 0 (the default).
#[derive(Debug, Clone, Copy, Default)]
pub struct DynamicCallLayout {
    /// `Object::Flag::IsECMAScriptFunctionObject`.
    pub object_flag_is_ecmascript_function: u16,
    /// `EcmascriptFunctionObject::shared_data` (pointer).
    pub ecmascript_function_shared_data: u32,
    /// `SharedFunctionInstanceData::executable` (pointer).
    pub shared_data_executable: u32,
    /// `SharedFunctionInstanceData::asm_call_metadata` (u64): the formal
    /// parameter count in the low 32 bits, and the flags below.
    pub shared_data_asm_call_metadata: u32,
    /// `Executable::jit_entry_slot` (u32): the executable's slot in the JIT
    /// entry table.
    pub executable_jit_entry_slot: u32,
    /// The address of the JIT entry table's entries: what calls of the
    /// executable of each slot enter its frames with, never null. Without
    /// JIT code, it is an entry that makes the frame the running one and
    /// returns `JitStatus::Resume`, so that the interpreter runs it. Slot 0
    /// has that entry and belongs to no executable.
    pub jit_entry_table: u64,
    /// Slots are masked with this, which keeps them inside the table.
    pub jit_entry_slot_mask: u32,
    /// Where the table keeps the address of each slot's executable, as a
    /// byte offset from its entries.
    pub jit_entry_table_owners: u32,
    pub metadata_can_inline_call: u64,
    /// The flag of async functions whose calls run in an inline frame that returns the function's promise (see
    /// `RuntimeOffsets::execution_context_returns_promise_to_caller`). The call stub leaves the calls of async
    /// functions to the runtime if it is 0 (the default).
    pub metadata_can_inline_async_call: u64,
    /// `ExecutionContext::NO_YIELD_CONTINUATION`: the `yield_continuation` of a frame that is not suspended.
    pub no_yield_continuation: u32,
    pub metadata_function_environment_needed: u64,
    pub metadata_uses_this: u64,
    pub metadata_strict: u64,
    /// `Executable::registers_and_locals_and_constants_count` (u32).
    pub executable_registers_and_locals_and_constants_count: u32,
    /// `Shape::realm` (pointer).
    pub shape_realm: u32,
    /// The exact class and fields of bound functions, or 0 without bound call support.
    pub bound_function_class: u64,
    pub bound_function_target: u32,
    pub bound_function_this: u32,
    pub bound_function_argument_count: u32,
    /// `Object::Flag::IsRawNativeFunction`, or 0 if JIT code makes no
    /// dynamic calls of raw native functions.
    pub object_flag_is_raw_native_function: u16,
    /// `RawNativeFunction::native_function_index` (u32).
    pub raw_native_function_index: u32,
    /// `VmHead::native_function_table_data` (pointer to `NativeFunctionTableEntry`).
    pub vm_native_function_table: u32,
    /// `NATIVE_FUNCTION_TABLE_INDEX_MASK`: native function indices are masked with it, which keeps them inside the
    /// table.
    pub native_function_table_index_mask: u32,
    /// `sizeof(NativeFunctionTableEntry)`, a power of two.
    pub native_function_table_entry_size: u32,
    /// `NativeFunctionTableEntry::function`: the raw native function.
    pub native_function_table_entry_function: u32,
    /// `CallEnvironment libjs_jit_prepare_call_environment(VM*, ECMAScriptFunctionObject*, u64 this_argument)`,
    /// or 0 if JIT code makes no dynamic calls of functions that need a
    /// function environment or the resolution of their this value: returns
    /// the callee frame's environment (null to take the generic path) and
    /// this value.
    pub prepare_call_environment: u64,
    /// `SharedFunctionInstanceData::call_environment_template` (pointer to
    /// a `CallEnvironmentTemplate` cell, null until the runtime makes one,
    /// decoded into the heap region like a cell value), or 0
    /// if call stubs leave every function environment to
    /// `prepare_call_environment`. The stub allocates the function
    /// environment of a call itself from the callee's template, the way
    /// `ObjectAllocationInfo` describes (with the heap from
    /// `RuntimeInfo::object_allocation`): it fills the cell with the
    /// template's words, then stores the pointer to its binding values (the
    /// cell's address plus the template's binding values offset, unless that
    /// is 0), the callee's environment as its outer environment, the callee
    /// as its function object and, if the template binds `this`, the call's
    /// `this` value, which must need no conversion.
    pub shared_data_call_environment_template: u32,
    /// The fields of a `CallEnvironmentTemplate`: the size class (u64), the
    /// cell size (u64), the binding values offset and initial values (u32 each), whether calls bind
    /// `this` (u64, 0 or 1), and the words of the environment.
    pub call_environment_template_size_class: u32,
    pub call_environment_template_cell_size: u32,
    pub call_environment_template_binding_values_offset: u32,
    pub call_environment_template_initial_values: u32,
    pub call_environment_template_binds_this: u32,
    pub call_environment_template_has_function_fields: u32,
    pub call_environment_template_words: u32,
    /// The address of a table of the addresses of the local free lists of
    /// the function environment size classes, which the stub pops the cell
    /// of a template's size class from, masked with
    /// `function_environment_size_class_mask` into the table.
    pub function_environment_free_lists: u64,
    pub function_environment_size_class_mask: u32,
    /// The number of words of a `FunctionEnvironment`.
    pub function_environment_words: u32,
    /// The number of words of a `DeclarativeEnvironment`, which the first words of a `FunctionEnvironment` are.
    pub declarative_environment_words: u32,
    /// `FunctionEnvironment` fields: the pointer to its binding values, its
    /// outer environment, its function object and its this value.
    pub function_environment_binding_values: u32,
    pub function_environment_outer: u32,
    pub function_environment_function_object: u32,
    pub function_environment_this_value: u32,
    /// The address of the call stub (see `codegen::generate_call_stub()`),
    /// or 0 if JIT code makes every call it does not make directly through
    /// `RuntimeInfo::jit_call`.
    pub call_stub: u64,
}

/// The allocation contract for plain objects (`JS::Object` created with a
/// shape, as `NewObject` does).
///
/// Plain objects come in size classes by how many named property values they
/// hold inline, right in their cell. An object is created in the first size
/// class whose `inline_capacity` is at least the property count of its shape,
/// or `empty_object_inline_capacity` for a shape without properties (see
/// `size_class_for()`). JIT code can only allocate objects that fit a size
/// class itself.
///
/// Fast path, entirely inline, with no call, with the size class's
/// `allocator`, `cell_size` and `inline_capacity`:
/// 1. If `size_classes` is empty, there is no fast path (sanitizer builds and
///    GC stress testing allocate every cell through the heap).
/// 2. Let `allocated` = the u64 at `heap + heap_allocated_bytes_offset`. If
///    `allocated + cell_size` > the u64 at `heap + heap_threshold_offset`,
///    take the slow path (the heap collects garbage there).
/// 3. Let `cursor` = the pointer at `allocator + local_cursor_offset`. If it
///    is not below the pointer at `allocator + local_end_offset`, take the
///    slow path to refill the allocator.
/// 4. Let `stride` = the u64 at `allocator + local_stride_offset`. Store
///    `cursor + stride` at `allocator + local_cursor_offset`. If `stride`
///    is 8, `cell` is the pointer at `cursor` in the allocator's array of
///    free cell addresses outside the heap region. Otherwise `cell` is
///    `cursor` itself, in a contiguous run of free cells.
/// 5. Store `allocated + cell_size` to `heap + heap_allocated_bytes_offset`.
/// 6. Copy `template` (`8 * template.len()` bytes, the start of every cell) to
///    `cell`. Then store `inline_capacity` (a u8) at
///    `cell + inline_capacity_offset`, the shape at `cell + shape_offset`,
///    `cell + plain_inline_storage_offset` (the address) at
///    `cell + named_properties_offset`, and at
///    `cell + plain_inline_storage_offset + 8 * index` the value of each named
///    property (in shape order; NaN-boxed `undefined` for the ones not
///    initialized yet) followed by NaN-boxed `undefined` up to
///    `inline_capacity` values.
///
/// No garbage can be collected between steps 2 and 6, and the cell needs no
/// marking: local free cells only ever come from
/// blocks that the incremental sweep is done with.
///
/// Slow path: `Object* libjs_jit_allocate_object(VM*, Shape*, u32 reserve)`
/// returns a complete object of that shape with every named property
/// `undefined` (for any property count), with room for `reserve` properties
/// inline if a size class has room for them. It may collect garbage, like
/// any call.
#[derive(Debug, Clone, Copy, Default)]
pub struct ObjectAllocationInfo {
    /// By ascending `inline_capacity`.
    pub size_classes: List<ObjectSizeClass>,
    pub empty_object_inline_capacity: u32,
    pub heap: u64,
    pub heap_allocated_bytes_offset: u32,
    pub heap_threshold_offset: u32,
    /// Offsets in an allocator's local free cells, relative to its `allocator` address.
    pub local_cursor_offset: u32,
    pub local_end_offset: u32,
    pub local_stride_offset: u32,
    /// The bytes every new plain object starts with, as u64 words, and the slots in them.
    pub template: List<u64>,
    pub template_slots: List<CellSlot>,
    pub shape_offset: u32,
    pub named_properties_offset: u32,
    /// Where the inline named storage of the objects of other classes starts.
    pub inline_storage_offset: u32,
    /// Where the inline named storage of plain objects starts, which is below `inline_storage_offset`.
    pub plain_inline_storage_offset: u32,
    /// `Object::inline_named_capacity` (u8).
    pub inline_capacity_offset: u32,
    /// `Object* libjs_jit_allocate_object(VM*, Shape*, u32 reserve)`.
    pub slow_path: u64,
}

impl ObjectAllocationInfo {
    /// The size class JIT code allocates plain objects whose shape has
    /// `property_count` properties in, or `None` if it must take the slow path.
    pub fn size_class_for<'a>(&self, snapshot: &'a Snapshot, property_count: u32) -> Option<&'a ObjectSizeClass> {
        let inline_values = if property_count == 0 {
            self.empty_object_inline_capacity
        } else {
            property_count
        };
        snapshot[self.size_classes]
            .iter()
            .find(|size_class| size_class.inline_capacity >= inline_values)
    }
}

/// The allocation contract for rope strings (`JS::RopeString`, the
/// concatenation of two strings), with the heap fields of
/// `ObjectAllocationInfo`.
///
/// Concatenating two non-empty strings of at least `min_length` code units
/// together (and fewer than `u32::MAX`) makes a rope string. JIT code
/// allocates its cell like a plain object's (steps 1 to 4 of
/// `ObjectAllocationInfo`, with `allocator` and `cell_size`), copies
/// `template` (`8 * template.len()` bytes) to it, and stores the length
/// (u32) at `cell + length_offset` and the halves (cell pointers) at
/// `cell + lhs_offset` and `cell + rhs_offset`. If `allocator` is 0, there is
/// no fast path. Where there is no local free cell or the heap wants to
/// collect garbage, JIT code calls
/// `PrimitiveString* slow_path(VM*, PrimitiveString* lhs, PrimitiveString* rhs)`
/// instead. This returns the concatenation and also handles short strings
/// missing from the fly string cache. If `slow_path` is 0, the interpreter
/// concatenates the strings.
#[derive(Debug, Clone, Copy, Default)]
pub struct RopeAllocationInfo {
    /// The `GC::CellAllocator` of rope strings.
    pub allocator: u64,
    pub cell_size: u32,
    /// The bytes every new rope string starts with, as u64 words, and the slots in them.
    pub template: List<u64>,
    pub template_slots: List<CellSlot>,
    pub lhs_offset: u32,
    pub rhs_offset: u32,
    pub length_offset: u32,
    pub min_length: u32,
    /// The most code units a string can have.
    pub max_length: u32,
    pub slow_path: u64,
}

/// A substring allocated from the local free list uses the heap fields
/// of ObjectAllocationInfo like a rope. Copy the template, replacing
/// the length, start and compressed source at the offsets in the layout.
/// Only use this for proper substrings of flat strings above the inline
/// capacity, so the runtime can copy short results and fold nested views.
#[derive(Debug, Clone, Copy, Default)]
pub struct SubstringAllocationInfo {
    pub allocator: u64,
    pub cell_size: u32,
    pub template: List<u64>,
    pub template_slots: List<CellSlot>,
    pub inline_capacity: u32,
}

/// The allocation contract for arrays with packed elements (`JS::Array`
/// of the compiled code's realm, with `%Array.prototype%`), with the heap
/// fields of `ObjectAllocationInfo`.
///
/// An array of `count` elements takes an array cell (`allocator`,
/// `cell_size`) and, unless `count` is 0, a storage cell of the first
/// storage size class with a `capacity` of at least `count`. JIT code only
/// allocates both itself if both local free lists have a cell: it checks
/// the heap's threshold for both cells, pops both cells, and adds both cell
/// sizes to the heap's total allocated bytes and to its allocated bytes
/// since the last collection. Then:
/// 1. Copy `template` to the array cell and store
///    `array + inline_storage_offset` at `array + named_properties_offset`
///    (see `ObjectAllocationInfo`).
/// 2. For storage, copy `storage_template` to the storage cell, store the
///    capacity (u32) at `storage + storage_capacity_offset` and the element
///    values from `storage + storage_values_offset` on, the empty value
///    after the `count` elements, then store the address of the first value
///    at `array + RuntimeLayout::object_indexed_elements`,
///    `indexed_storage_kind_packed` (u8) at `object_indexed_storage_kind`
///    and `count` (u32) at `object_indexed_array_like_size`.
///
/// The template refers to `shape`, which code that allocates arrays embeds.
/// If `allocator` is 0, there is no fast path. Slow path:
/// `Array* libjs_jit_allocate_array(VM*, u32 count)` returns an array of
/// `count` packed `undefined` elements. For a shared allocation the code
/// needs no storage cell. It asks for zero elements on the slow path.
/// Both paths install the shared buffer and record its length and kind.
#[derive(Debug, Clone, Copy, Default)]
pub struct ArrayAllocationInfo {
    pub allocator: u64,
    pub cell_size: u32,
    pub template: List<u64>,
    pub template_slots: List<CellSlot>,
    pub shape: CellId,
    /// By ascending capacity.
    pub storage_size_classes: List<StorageSizeClass>,
    pub storage_template: List<u64>,
    pub storage_values_offset: u32,
    pub storage_capacity_offset: u32,
    pub slow_path: u64,
}

/// The allocation contract for the function objects of closures
/// (`NewFunction` of a plain function without a home object), with the heap
/// fields of `ObjectAllocationInfo`.
///
/// JIT code allocates the cell like a plain object's (steps 1 to 4 of
/// `ObjectAllocationInfo`, with `allocator` and `cell_size`), copies the
/// closure template's `words` to it, and stores
/// `cell + ObjectAllocationInfo::inline_storage_offset` at
/// `cell + ObjectAllocationInfo::named_properties_offset`, and the lexical
/// and private environments of the frame (cell pointers) at
/// `RuntimeOffsets::ecmascript_function_environment` and
/// `ecmascript_function_private_environment`. If `allocator` is 0, there is
/// no fast path. Slow path:
/// `ECMAScriptFunctionObject* libjs_jit_clone_function(VM*, Value const* sample_slot, Environment*, PrivateEnvironment*)`.
#[derive(Debug, Clone, Copy, Default)]
pub struct FunctionAllocationInfo {
    pub allocator: u64,
    pub cell_size: u32,
    pub slow_path: u64,
}

/// A size class of element storage (see `ArrayAllocationInfo`).
#[derive(Debug, Clone, Copy, Default)]
pub struct StorageSizeClass {
    pub allocator: u64,
    pub cell_size: u32,
    pub capacity: u32,
}

/// A size class of plain objects (see `ObjectAllocationInfo`).
#[derive(Debug, Clone, Copy, Default)]
pub struct ObjectSizeClass {
    /// The `GC::CellAllocator` of the size class.
    pub allocator: u64,
    pub cell_size: u32,
    /// How many named property values objects of this size class hold inline.
    pub inline_capacity: u32,
}

/// Byte offsets of the fields generated code accesses, as
/// `Libraries/LibJS/Rust/src/jit/runtime_info.rs` takes them from the runtime's
/// layout types.
#[derive(Debug, Clone, Copy, Default)]
pub struct RuntimeOffsets {
    /// `ExecutionContext::program_counter` (u32).
    pub execution_context_program_counter: u32,
    /// `ExecutionContext::jit_frame_pointer_low_half` (u32).
    pub execution_context_jit_frame_pointer_low_half: u32,
    /// `ExecutionContext::lexical_environment` (cell pointer).
    pub execution_context_lexical_environment: u32,
    /// `ExecutionContext::private_environment` (cell pointer).
    pub execution_context_private_environment: u32,
    /// `ExecutionContext::frame_initialized` (bool).
    pub execution_context_frame_initialized: u32,
    /// `ExecutionContext::executable` (cell pointer).
    pub execution_context_executable: u32,
    /// `Executable::idle_collection_count` (u8), which JIT code clears at its entry like the interpreter's Enter, or 0
    /// for code that does not.
    pub executable_idle_collection_count: u32,
    /// `sizeof(ExecutionContext)`: where the slots start.
    pub execution_context_slots: u32,
    /// `VmHead::running_execution_context`.
    pub vm_running_execution_context: u32,
    /// `VmHead::current_realm` (cell pointer), the realm of the running
    /// frame. JIT code calls ECMAScript functions of another realm through
    /// the runtime, which changes it, and compiles no call of them inline.
    /// Its calls of native functions in lightweight frames change it
    /// themselves.
    pub vm_current_realm: u32,
    /// `Vm::jit_native_stack_limit` (u64): JIT code exits at entry if the
    /// stack pointer is below it, and its calls take their slow paths,
    /// which run the callee in the interpreter.
    pub vm_jit_native_stack_limit: u32,
    /// `PrivateEnvironment::outer`.
    pub private_environment_outer: u32,
    /// `Object::flags` (u16).
    pub object_flags: u32,
    /// `VM_INTERPRETER_STACK_TOP` and `VM_INTERPRETER_STACK_LIMIT`: the
    /// interpreter stack's next free byte and its end (pointers). JIT code
    /// that may materialize inlined frames checks at entry that they fit
    /// between the two, and exits to the interpreter otherwise.
    pub vm_interpreter_stack_top: u32,
    pub vm_interpreter_stack_limit: u32,
    /// `Object::shape` (cell pointer).
    pub object_shape: u32,
    /// `Object::named_properties`: a pointer to the object's named property
    /// values, one `Value` per property offset, wherever they are stored.
    pub object_named_properties: u32,
    /// `Shape::dictionary_generation` (u32).
    pub shape_dictionary_generation: u32,
    /// `WatchpointSet::valid` (bool).
    pub prototype_chain_validity_valid: u32,
    /// `Accessor::getter` and `Accessor::setter` (cell pointers, null if
    /// none).
    pub accessor_getter: u32,
    pub accessor_setter: u32,
    /// `ExecutionContext::function` (cell pointer).
    pub execution_context_function: u32,
    /// `ExecutionContext::realm_without_function` (cell pointer), which
    /// the lightweight frame of a native function call sets to the
    /// caller's realm. JIT code stores its own realm there.
    pub execution_context_realm_without_function: u32,
    /// `ExecutionContext::variable_environment` (cell pointer).
    pub execution_context_variable_environment: u32,
    /// `ExecutionContext::frame_id` (u64).
    pub execution_context_frame_id: u32,
    /// `ExecutionContext::yield_continuation` (u32).
    pub execution_context_yield_continuation: u32,
    /// `ExecutionContext::suspend_kind` (SuspendKind, u8).
    pub execution_context_suspend_kind: u32,
    /// `ExecutionContext::caller_is_construct` (bool).
    pub execution_context_caller_is_construct: u32,
    /// `ExecutionContext::this_value` (a value, empty if absent).
    pub execution_context_this_value: u32,
    /// `ExecutionContext::caller_frame` (pointer).
    pub execution_context_caller_frame: u32,
    /// `ExecutionContext::passed_argument_count` (u32).
    pub execution_context_passed_argument_count: u32,
    /// `ExecutionContext::caller_return_pc` (u32).
    pub execution_context_caller_return_pc: u32,
    /// `ExecutionContext::caller_dst_raw` (u32).
    pub execution_context_caller_dst_raw: u32,
    /// `ExecutionContext::registers_and_constants_and_locals_and_arguments_count` (u32).
    pub execution_context_slot_count: u32,
    /// `ExecutionContext::argument_count` (u32).
    pub execution_context_argument_count: u32,
    /// `ExecutionContext::returns_to_native_caller` (bool).
    pub execution_context_returns_to_native_caller: u32,
    /// `ExecutionContext::runs_jit_code` (bool).
    pub execution_context_runs_jit_code: u32,
    /// `ExecutionContext::caller_is_derived_construct` (bool).
    pub execution_context_caller_is_derived_construct: u32,
    /// `ExecutionContext::returns_promise_to_caller` (bool).
    pub execution_context_returns_promise_to_caller: u32,
    /// `ExecutionContext::new_target` (a value).
    pub execution_context_new_target: u32,
    /// `EcmascriptFunctionObject::environment` (cell pointer).
    pub ecmascript_function_environment: u32,
    /// `EcmascriptFunctionObjectWithRareData::private_environment` (cell
    /// pointer), of functions with the flag for it.
    pub ecmascript_function_private_environment: u32,
    /// `Object::class_bits` (u8).
    pub object_class_bits: u32,
    /// The bit of `Object::class_bits` of an ECMAScript function that has
    /// a private environment field.
    pub ecmascript_function_flag_has_rare_data: u32,
}

/// How much one compile job inlines, in bytecode instructions of the callees,
/// where `bytecode::InliningCost` counts them for the maximum and the budget.
/// The default inlines nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct InliningLimits {
    /// Callees of at most this many instructions are always inlined.
    pub always_inlined_instructions: u32,
    /// Otherwise, callees of at most this many instructions are inlined...
    pub max_instructions: u32,
    /// ...as long as all inlined callees together have at most this many.
    pub budget_instructions: u32,
    /// Constructors of at most this many instructions are inlined into
    /// their constructs whatever the budget says: constructs that are not
    /// inlined go through the generic construct path, which costs more than
    /// most constructors that only initialize the properties of `this`.
    pub max_construct_instructions: u32,
    /// Inlined calls nest at most this deep.
    pub max_depth: u32,
}

/// Options of one compile job.
#[derive(Debug, Clone, Copy, Default)]
pub struct CompileOptions {
    /// Return the IR and the register allocation as text in `CompiledCode::dump`.
    pub dump_ir: bool,
    /// Return the IR after building it and after every pass as text in
    /// `CompiledCode::dump`, each headed by "=== after <pass>".
    pub dump_passes: bool,
    /// Return the machine code, annotated with the IR, as text in `CompiledCode::dump`.
    pub dump_asm: bool,
    /// Check the invariants of the IR between passes, also in release builds.
    pub verify_ir: bool,
    /// The loop back edge whose tier-up budget ran out, if a loop (rather
    /// than calls) triggered the compile. Only it gets an on-stack
    /// replacement entry: such an entry merges into the loop, which costs
    /// every iteration.
    pub osr_pc: Option<u32>,
    /// Whether the compiled executable is top-level code, which runs once: no frame of it enters the code at its
    /// start once a loop triggered the compile.
    pub runs_once: bool,
    /// Whether a debugger is attached. The code then keeps the values of variables in scope that are never read again,
    /// has a `SiteKind::Suspended` site wherever it runs other code, leaves after it once it is invalidated, and exits at
    /// `debugger` statements.
    pub is_debuggable: bool,
    pub inlining: InliningLimits,
    pub stress: StressOptions,
    /// Return what the code contains in `CompiledCode::coverage`.
    pub coverage: bool,
}

/// Options that make compiled code take its rare paths often, for testing
/// the compiler. All of them are off by default.
#[derive(Debug, Clone, Copy, Default)]
pub struct StressOptions {
    /// The address of a u32 that compiled code counts down before every
    /// node that can exit, taking the node's exit when it reaches 0 (the
    /// runtime then sets it again), or 0 for none. Every node may exit at
    /// its start, before it has any effect, so these exits are always
    /// correct; they show whether the frame states are.
    pub exit_countdown: u64,
    /// Every loop back edge that ran gets an on-stack replacement entry,
    /// not only `CompileOptions::osr_pc`.
    pub osr_at_every_loop: bool,
    /// The register allocator assigns values only to the registers calls
    /// take their arguments and return their results in and two more, so
    /// that values get spilled and reloaded far more often.
    pub few_registers: bool,
}

/// A list of rows of type `T` of a snapshot. The snapshot gives its rows: `&snapshot[list]`. A list is only good for
/// the snapshot it was added to.
pub type List<T> = ak::RowList<T>;

/// A large part that few rows have: a list with one row, or none (see `Snapshot::optional()`). It takes no room in the
/// rows that do not have it, which are written and copied for every property lookup cache and call site.
pub type OptionalRow<T> = List<T>;

/// A list of a snapshot that is being written row by row (see `SnapshotWriter::begin()`).
#[must_use]
pub struct ListStart<T> {
    rows: PhantomData<fn() -> T>,
}

/// A type that snapshots have lists of.
pub trait Row: Copy + Send + Sync + 'static {
    #[doc(hidden)]
    const INDEX: usize;
    #[doc(hidden)]
    fn open(lists: &OpenLists) -> &Column<Self>;
    #[doc(hidden)]
    fn open_mut(lists: &mut OpenLists) -> &mut Column<Self>;
}

/// How many bytes of rows a list that is written row by row holds at most.
const MAX_OPEN_LIST_BYTES: usize = 16 * 1024 * 1024;

macro_rules! rows {
    ($($name:ident: $row:ty,)*) => {
        #[allow(non_camel_case_types)]
        enum RowIndex {
            $($name,)*
        }

        const ROW_TYPE_COUNT: usize = [$(RowIndex::$name,)*].len();

        /// For each type of row, the rows of the list that is being written row by row, if one is. A snapshot is
        /// one block of lists, so the rows of a list have to be next to each other, and lists of other types get
        /// written while the list gets its rows. So the rows wait here until the list ends.
        ///
        /// This is memory that comes straight from the system, and it keeps that memory: one of these serves
        /// capture after capture, and its memory goes back to the system as a whole when it is dropped.
        #[derive(Debug)]
        pub struct OpenLists {
            $($name: Column<$row>,)*
            /// Whether a list of each type is being written.
            open: [bool; ROW_TYPE_COUNT],
        }

        impl OpenLists {
            pub fn new() -> Self {
                Self {
                    $($name: Column::new(MAX_OPEN_LIST_BYTES / size_of::<$row>(), c"JIT snapshot open lists"),)*
                    open: [false; ROW_TYPE_COUNT],
                }
            }

            /// Drops the lists that are being written.
            fn reset(&mut self) {
                $(self.$name.clear();)*
                self.open = [false; ROW_TYPE_COUNT];
            }
        }

        impl Default for OpenLists {
            fn default() -> Self {
                Self::new()
            }
        }

        $(
            impl Row for $row {
                const INDEX: usize = RowIndex::$name as usize;

                fn open(lists: &OpenLists) -> &Column<Self> {
                    &lists.$name
                }

                fn open_mut(lists: &mut OpenLists) -> &mut Column<Self> {
                    &mut lists.$name
                }
            }
        )*
    };
}

rows! {
    bytes: u8,
    halves: u16,
    offsets: u32,
    words: u64,
    cells: CellId,
    cell_slots: CellSlot,
    exception_handlers: ExceptionHandler,
    variable_ranges: (u32, u32, u32),
    exit_sites: (u32, ExitKind),
    builtin_exit_sites: (CellId, u32, ExitKind),
    property_caches: PropertyCacheSnapshot,
    property_cache_entries: PropertyCacheEntrySnapshot,
    call_feedback: CallFeedbackSnapshot,
    direct_call_targets: DirectCallTarget,
    forwarded_calls: ForwardedCallSnapshot,
    argument_shapes: ArgumentShapeSnapshot,
    own_value_slots: OwnValueSlot,
    proxy_gets: ProxyGetSnapshot,
    keyed_feedback: KeyedFeedbackSnapshot,
    captured_bindings: (EnvironmentCoordinate, GlobalValueSnapshot),
    final_bindings: FinalBindingSnapshot,
    own_environment_ranges: (u32, u32),
    imports: ImportSnapshot,
    namespace_exports: NamespaceExportSnapshot,
    object_shape_caches: Option<ShapeSnapshot>,
    descriptor_literals: DescriptorLiteralSnapshot,
    literal_properties: LiteralPropertySnapshot,
    closure_templates: Option<ClosureTemplateSnapshot>,
    lexical_environment_templates: Option<LexicalEnvironmentTemplateSnapshot>,
    environment_templates: EnvironmentTemplateSnapshot,
    global_caches: Option<GlobalCacheSnapshot>,
    private_methods: PrivateMethodSnapshot,
    field_definitions: FieldDefinitionSnapshot,
    inline_executables: Option<u32>,
    object_size_classes: ObjectSizeClass,
    storage_size_classes: StorageSizeClass,
}

/// The input of one compile job.
///
/// The thread of the VM writes it and a compile thread reads it. All its lists are in one block of memory, list
/// after list, and its executables are in a second one. Both come straight from the system and go back there as a
/// whole. A snapshot that was cleared keeps its memory for what is written next, so a snapshot that is used again
/// and again takes nothing from the system and nothing from the heap.
#[derive(Debug)]
pub struct Snapshot {
    /// Index 0 is the function being compiled; the rest are inlining candidates.
    pub executables: Column<ExecutableSnapshot>,
    rows: RowBlock,
    pub runtime: RuntimeInfo,
    pub options: CompileOptions,
    /// Whether a row had no room (see `is_complete()`).
    overflowed: bool,
}

impl Snapshot {
    const MAX_EXECUTABLES: usize = 1 << 16;
    /// How many bytes of rows the lists of a snapshot hold at most. A capture that needs more gives a snapshot that
    /// is not complete (see `is_complete()`).
    const MAX_ROW_BYTES: usize = 64 * 1024 * 1024;
    /// How many bytes of rows and how many executables a snapshot keeps the memory for when it serves the next
    /// capture: the first step its memory grows by.
    const SPARE_ROW_BYTES: usize = 64 * 1024;
    const SPARE_EXECUTABLES: usize = 64 * 1024 / size_of::<ExecutableSnapshot>();

    pub fn new() -> Self {
        Self {
            executables: Column::new(Self::MAX_EXECUTABLES, c"JIT snapshot executables"),
            rows: RowBlock::new(Self::MAX_ROW_BYTES, c"JIT snapshot rows"),
            runtime: RuntimeInfo::default(),
            options: CompileOptions::default(),
            overflowed: false,
        }
    }

    /// Makes this a snapshot of nothing, which keeps its memory. The lists of the snapshot are lists of no snapshot
    /// after this.
    pub fn clear(&mut self) {
        self.executables.clear();
        self.rows.clear();
        self.runtime = RuntimeInfo::default();
        self.options = CompileOptions::default();
        self.overflowed = false;
    }

    /// Gives memory back to the system: what is above the needs of a usual snapshot.
    pub fn trim(&mut self) {
        self.executables.trim(Self::SPARE_EXECUTABLES);
        self.rows.trim(Self::SPARE_ROW_BYTES);
    }

    /// Whether the snapshot holds all that was written into it. One that does not is too large to compile, and has
    /// lists that miss rows.
    pub fn is_complete(&self) -> bool {
        !self.overflowed
    }

    /// Adds an executable, and returns its index.
    pub fn add_executable(&mut self, executable: ExecutableSnapshot) -> u32 {
        let index = self.executables.len() as u32;
        if self.executables.try_push(executable).is_err() {
            self.overflowed = true;
        }
        index
    }

    /// Adds `rows` as a list.
    pub fn add<T: Row>(&mut self, rows: &[T]) -> List<T> {
        self.rows.try_add(rows).unwrap_or_else(|_| {
            self.overflowed = true;
            List::empty()
        })
    }

    /// Adds `row`, if there is one.
    pub fn add_optional<T: Row>(&mut self, row: Option<T>) -> OptionalRow<T> {
        self.add(row.as_slice())
    }

    /// The row that `add_optional()` added, if there was one.
    pub fn optional<T: Row>(&self, row: OptionalRow<T>) -> Option<T> {
        self[row].first().copied()
    }
}

impl Default for Snapshot {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Row> Index<List<T>> for Snapshot {
    type Output = [T];

    fn index(&self, list: List<T>) -> &[T] {
        self.rows.rows(list)
    }
}

impl<T: Row> IndexMut<List<T>> for Snapshot {
    fn index_mut(&mut self, list: List<T>) -> &mut [T] {
        self.rows.rows_mut(list)
    }
}

/// A snapshot that is being captured, with what writes its lists row by row: `begin()`, `push()` and `end()`. A list
/// that is ready is added in one go, with `Snapshot::add()`.
pub struct SnapshotWriter<'a> {
    snapshot: &'a mut Snapshot,
    lists: OpenLists,
}

impl<'a> SnapshotWriter<'a> {
    /// Writes into `snapshot`, with the memory of `lists` for the lists that are written row by row.
    pub fn new(snapshot: &'a mut Snapshot, mut lists: OpenLists) -> Self {
        lists.reset();
        Self { snapshot, lists }
    }

    /// The memory for lists that are written row by row, for the next capture. The snapshot keeps what was written.
    pub fn finish(self) -> OpenLists {
        self.lists
    }

    /// Starts a list, which gets the rows that `push()` adds until `end()`. Only one list of a type of row can be
    /// written at a time.
    pub fn begin<T: Row>(&mut self) -> ListStart<T> {
        // NB: Rows of two lists that mix would be wrong input for the compiler, so this is checked in every build.
        assert!(!self.lists.open[T::INDEX], "another list of this type is being written");
        self.lists.open[T::INDEX] = true;
        ListStart { rows: PhantomData }
    }

    /// Adds a row to the list of its type that is being written.
    pub fn push<T: Row>(&mut self, row: T) {
        assert!(self.lists.open[T::INDEX], "no list of this type is being written");
        if T::open_mut(&mut self.lists).try_push(row).is_err() {
            self.snapshot.overflowed = true;
        }
    }

    /// Adds rows to the list of their type that is being written.
    pub fn extend<T: Row>(&mut self, rows: impl ExactSizeIterator<Item = T>) {
        assert!(self.lists.open[T::INDEX], "no list of this type is being written");
        if T::open_mut(&mut self.lists).try_extend(rows).is_err() {
            self.snapshot.overflowed = true;
        }
    }

    /// The rows that the list that is being written has so far.
    pub fn rows_of<T: Row>(&self, _list: &ListStart<T>) -> &[T] {
        T::open(&self.lists)
    }

    /// Drops the rows of the list that is being written.
    pub fn drop_rows<T: Row>(&mut self, _list: &ListStart<T>) {
        T::open_mut(&mut self.lists).clear();
    }

    /// Ends the list that is being written, and adds it to the snapshot.
    pub fn end<T: Row>(&mut self, _list: ListStart<T>) -> List<T> {
        assert!(self.lists.open[T::INDEX], "no list of this type is being written");
        self.lists.open[T::INDEX] = false;
        let rows = T::open_mut(&mut self.lists);
        let list = self.snapshot.add(rows);
        rows.clear();
        list
    }
}

impl Deref for SnapshotWriter<'_> {
    type Target = Snapshot;

    fn deref(&self) -> &Snapshot {
        self.snapshot
    }
}

impl DerefMut for SnapshotWriter<'_> {
    fn deref_mut(&mut self) -> &mut Snapshot {
        self.snapshot
    }
}

/// The boxed @@iterator symbol and the builtin at that key on %String.prototype%.
/// Code using these must embed the watchpoint and depend on its validity.
#[derive(Debug, Clone, Copy)]
pub struct StringIterationSnapshot {
    pub symbol: u64,
    pub method: CellId,
    pub watchpoint: CellId,
}

/// The VM's strings of the results of `typeof`, as values.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TypeofStrings {
    pub number: u64,
    pub undefined: u64,
    pub object: u64,
    pub string: u64,
    pub symbol: u64,
    pub boolean: u64,
    pub bigint: u64,
    pub function: u64,
}

impl TypeofStrings {
    pub fn all(&self) -> [u64; 8] {
        [
            self.number,
            self.undefined,
            self.object,
            self.string,
            self.symbol,
            self.boolean,
            self.bigint,
            self.function,
        ]
    }
}

/// What the inline code of compiled nodes needs to know about the runtime's
/// data structures beyond `RuntimeOffsets`: offsets of their fields (byte
/// offsets into the named objects), the values of their flags and kinds,
/// and the addresses of the VM's caches, as `jit/runtime_info.rs` fills
/// them in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RuntimeLayout {
    /// `Object::indexed_elements`: a pointer to the first `Value` of the
    /// indexed elements buffer, or null.
    pub object_indexed_elements: u32,
    /// `Object::indexed_storage_kind` (u8).
    pub object_indexed_storage_kind: u32,
    /// `Object::indexed_array_like_size` (u32).
    pub object_indexed_array_like_size: u32,
    /// `INDEXED_ELEMENTS_CAPACITY`: where the indexed elements buffer keeps
    /// its capacity (u32), relative to the pointer to its first element.
    pub indexed_elements_capacity: i32,
    /// `IndexedStorageKind::None`, `IndexedStorageKind::Packed` and
    /// `IndexedStorageKind::Holey`.
    pub indexed_storage_kind_dictionary: u8,
    pub indexed_storage_kind_none: u8,
    pub indexed_storage_kind_packed: u8,
    pub indexed_storage_kind_holey: u8,
    pub indexed_storage_kind_shared: u8,
    /// `value_storage::MAX_CELL_CAPACITY`: packed and holey indexed storage
    /// with a larger capacity gives memory back where a truncation leaves a
    /// third of it or less in use (see `Object::truncate_indexed_elements()`
    /// in the runtime).
    pub indexed_elements_max_cell_capacity: u32,
    /// `Object::Flag::IsExtensible`.
    pub object_flag_is_extensible: u16,
    /// `Object::Flag::HasMagicalLengthProperty`, which only arrays have.
    pub object_flag_has_magical_length: u16,
    /// The class (pointer) of plain objects.
    pub object_class: u64,
    /// `Object::Flag::MayInterfereWithIndexedPropertyAccess`.
    pub object_flag_may_interfere: u16,
    /// Where an array keeps its flags (u8), and the bits of them that say that its length is not writable and that it
    /// is the target of a proxy.
    pub array_flags: u32,
    pub array_flag_length_not_writable: u8,
    pub array_flag_is_proxy_target: u8,
    /// `Shape::prototype`.
    pub shape_prototype: u32,
    /// `Shape::storage`: a word with `shape_extra_tag` set if it is the
    /// address of the shape's `ShapeExtra` plus that tag.
    pub shape_storage: u32,
    pub shape_extra_tag: u64,
    /// `ShapeExtra::property_iterator_cache` (compressed cell pointer, may be null).
    pub shape_extra_property_iterator_cache: u32,
    /// `Object::Flag::IsTypedArray`.
    pub object_flag_is_typed_array: u16,
    /// `Object::Flag::IsHTMLDDA`.
    pub object_flag_is_htmldda: u16,
    /// `Object::Flag::IsPlatformObject` and `Object::Flag::IsGlobalObject`.
    pub object_flag_is_platform_object: u16,
    pub host_object_host_class: u32,
    /// `HostObject::wrappable`, the implementation of a platform object.
    pub host_object_wrappable: u32,
    pub host_class_parent: u32,
    pub object_flag_is_global_object: u16,
    /// The flag of objects with other properties than those of their shape.
    pub object_flag_has_properties_beyond_shape: u16,
    /// Plain objects with these flags can have unimplemented or lazily initialized properties.
    pub object_flags_preventing_direct_enumeration: u16,
    /// `Object::Flag::RequiresSlowAddOwnProperty`.
    pub object_flag_requires_slow_add_own_property: u16,
    /// The capacity (u32) of heap named property storage, relative to the
    /// pointer to its first property.
    pub named_properties_capacity: i32,
    /// `Shape::property_count` (u32).
    pub shape_property_count: u32,
    pub shape_flags: u32,
    pub shape_flag_needs_property_filter: u8,
    /// `TypedArrayBase::cached_data_offset` (u64): the offset of the
    /// element data in the primitive storage cage, or
    /// `typed_array_cached_data_offset_invalid`.
    pub typed_array_cached_data_offset: u32,
    pub typed_array_cached_data_offset_invalid: u64,
    /// `ViewWindow::length` (u64).
    pub typed_array_array_length: u32,
    /// `ViewWindow::indexable_length` (u32): the length, at most 2^31, or 0
    /// while there is no cached data offset.
    pub typed_array_indexable_length: u32,
    /// `TypedArrayBase::byte_offset` (u64).
    pub typed_array_byte_offset: u32,
    /// `TypedArrayBase::viewed_array_buffer` (a pointer to the `ArrayBuffer`).
    pub typed_array_viewed_array_buffer: u32,
    /// `ArrayBuffer::shared_store_data_offset` (u64): the offset of the bytes of
    /// a fixed-length SharedArrayBuffer in a shared store in the primitive
    /// storage cage, or `typed_array_cached_data_offset_invalid`.
    pub array_buffer_shared_store_data_offset: u32,
    /// `TypedArrayBase::kind` (u8).
    pub typed_array_kind: u32,
    /// The bits in `Object::class_bits` that distinguish a typed array.
    pub typed_array_kind_tag: u8,
    /// `TypedArrayBase::Kind` values.
    pub typed_array_kind_uint8: u8,
    pub typed_array_kind_uint8_clamped: u8,
    pub typed_array_kind_uint16: u8,
    pub typed_array_kind_uint32: u8,
    pub typed_array_kind_int8: u8,
    pub typed_array_kind_int16: u8,
    pub typed_array_kind_int32: u8,
    pub typed_array_kind_float32: u8,
    pub typed_array_kind_float64: u8,
    /// The size of the primitive storage cage less one, which LibGC reports
    /// once it has reserved the cage. Compiled code finds typed array elements
    /// at `primitive_storage_cage_base + (cached_data_offset &
    /// primitive_storage_cage_offset_mask) + byte_index`, for 32-bit indices,
    /// which `GC::PrimitiveStorage::cage_guard_size` keeps within reach.
    pub primitive_storage_cage_offset_mask: u64,
    /// `BigInt::is_zero` (bool).
    pub big_int_is_zero: u32,
    /// `PrimitiveString::length_in_utf16_code_units` (u32).
    pub primitive_string_length: u32,
    /// `PrimitiveString::utf16_string`: the word of the string's storage,
    /// once it has one, which is the identity of a fly string.
    pub primitive_string_storage: u32,
    /// The byte of `PrimitiveString` that holds its interned flag, and the flag's bit
    /// in it: a string is interned if `byte & primitive_string_interned_mask` is not 0.
    pub primitive_string_is_interned: u32,
    pub primitive_string_interned_mask: u8,
    /// The bits of the same byte that hold the kind of a deferred string, zero once resolved.
    pub primitive_string_deferred_kind_mask: u8,
    /// Substrings store a compressed source string and a u32 code unit offset.
    pub primitive_string_deferred_kind_substring: u8,
    pub substring_source: u32,
    pub substring_start: u32,
    /// Starting at this kind, strings keep their characters in the cell at
    /// `primitive_string_inline_storage`, as bytes unless the kind is InlineUtf16.
    pub primitive_string_deferred_kind_inline: u8,
    pub primitive_string_deferred_kind_inline_utf16: u8,
    pub primitive_string_inline_storage: u32,
    /// Short `Utf16String`s store a tag with their code unit count and
    /// width, followed by aligned Latin-1 or UTF-16 code units.
    pub utf16_short_string_flag: u8,
    pub utf16_short_string_length_shift: u8,
    /// The lowest byte of the storage word of a static `Utf16String`, which
    /// has the short string flag too. Its data is in the table of static
    /// strings, at `utf16_static_string_data + (word >> 8) * 8`, with the
    /// layout of a `Utf16StringData`.
    pub utf16_static_string_tag: u8,
    /// The address of AK's table of the data of static strings, or 0 for
    /// code that does not read the characters of static strings.
    pub utf16_static_string_data: u64,
    /// `Utf16StringDataHeader::flags` (u32), and its flag for storage of UTF-16
    /// code units rather than ASCII bytes.
    pub utf16_string_data_flags: u32,
    pub utf16_string_data_has_utf16_storage: u32,
    /// Where the code units of a `Utf16StringData` start.
    pub utf16_string_data_storage: u32,
    /// The address of the VM's array of the strings of the 256 Latin-1
    /// characters (cell pointers), or 0 for code without one.
    pub single_latin1_character_strings: u64,
    /// `Object::class_bits` (u8): the builtin a function is plus one, if
    /// it is one.
    pub function_object_builtin: u32,
    /// The VM's empty string as a tagged value, or 0 for code without one.
    pub empty_string: u64,
    /// The strings `typeof` results in, as values, or all 0 for code
    /// without them.
    pub typeof_strings: TypeofStrings,
    /// The address of the VM's cache of strings with fly string storage
    /// (cell pointers, or null), or 0 for code without one. The string with
    /// the storage word `w` is at index
    /// `w.wrapping_mul(fly_string_hash_multiplier) >> fly_string_hash_shift` if present.
    pub fly_string_cache: u64,
    pub fly_string_hash_multiplier: u64,
    pub fly_string_hash_shift: u8,
    /// The address of the VM's cache of the concatenations that became
    /// property keys, or 0 for code without one. Its entries are
    /// `key_concatenation_cache_entry_size` bytes, and have the two strings
    /// of a concatenation at `key_concatenation_cache_lhs` and
    /// `key_concatenation_cache_rhs` and the string that it made at
    /// `key_concatenation_cache_string`, as values (0 in an empty entry).
    /// Entries for Object.prototype.toString have the empty value as
    /// their left operand, so no concatenation of strings matches them.
    /// The concatenation of the string values `l` and `r` is at index
    /// `((l >> 4) ^ ((r >> 4) * 33)) & key_concatenation_cache_mask` if it is
    /// there.
    pub key_concatenation_cache: u64,
    pub key_concatenation_cache_mask: u32,
    pub key_concatenation_cache_entry_size: u32,
    pub key_concatenation_cache_lhs: u32,
    pub key_concatenation_cache_rhs: u32,
    pub key_concatenation_cache_string: u32,
    /// The address of the VM's strings of the integers below
    /// `numeric_string_cache_size` (cell pointers, or null where it made
    /// none yet), or 0 for code without them.
    pub numeric_string_cache: u64,
    pub numeric_string_cache_size: u32,
    /// The address of the VM's cache of the strings of larger integers, or
    /// 0 for code without one: the entry of the integer `n` is at index
    /// `n & large_numeric_string_cache_mask`, entries are
    /// `large_numeric_string_cache_entry_size` bytes, and an entry has the
    /// string (cell pointer, or null) at
    /// `large_numeric_string_cache_string` if the integer (u64) at
    /// `large_numeric_string_cache_number` is `n`.
    pub large_numeric_string_cache: u64,
    pub large_numeric_string_cache_mask: u32,
    pub large_numeric_string_cache_entry_size: u32,
    pub large_numeric_string_cache_number: u32,
    pub large_numeric_string_cache_string: u32,
    /// `Environment::outer` (cell pointer).
    pub environment_outer: u32,
    /// `NativeFunction::realm`, a compressed cell pointer.
    pub native_function_realm: u32,
    /// `Realm::random_number_generator_state`: the two words of the state of the generator of `Math.random`.
    pub realm_random_number_generator_state: u32,
    /// The class (pointer) of `StringIterator`s.
    pub string_iterator_class: u64,
    /// `StringIterator::string`, a compressed cell pointer.
    pub string_iterator_string: u32,
    /// `StringIterator::position`, the code unit offset (u32).
    pub string_iterator_position: u32,
    /// The class (pointer) of `ArrayIterator`s, which starts their cells.
    pub array_iterator_class: u64,
    /// `ArrayIterator::array` (value): `[[IteratedArrayLike]]`.
    pub array_iterator_array: u32,
    /// `ArrayIterator::index` (u64): `[[ArrayLikeNextIndex]]`.
    pub array_iterator_index: u32,
    /// `ArrayIterator::iteration_kind` (u8): `[[ArrayLikeIterationKind]]`.
    pub array_iterator_kind: u32,
    /// The class (pointer) of `ProxyObject`s, which has no subclasses.
    pub proxy_object_class: u64,
    /// `ProxyObject::target` and `ProxyObject::handler` (compressed cell
    /// pointers), both null once revoked.
    pub proxy_target: u32,
    pub proxy_handler: u32,
    /// The class (pointer) of `Date`s, which has no subclasses.
    pub date_class: u64,
    /// `Date::date_value` (f64): `[[DateValue]]`.
    pub date_value: u32,
    /// The class (pointer) of `DataView`s, which has no subclasses.
    pub data_view_class: u64,
    /// `DeclarativeEnvironment::binding_values`, the pointer to the first `Value`.
    pub declarative_environment_binding_values: u32,
    /// `DeclarativeEnvironment::serial_number` (u64).
    pub declarative_environment_serial: u32,
    /// `Realm::global_object` (cell pointer).
    pub realm_global_object: u32,
    /// `Realm::global_declarative_environment` (cell pointer).
    pub realm_global_declarative_environment: u32,
    /// The pointer to the first `GlobalVariableCache` of an `Executable`.
    pub executable_global_variable_caches: u32,
    /// `sizeof(GlobalVariableCache)`.
    pub global_variable_cache_size: u32,
    /// `GlobalVariableCache::environment_serial_number` (u64).
    pub global_variable_cache_environment_serial: u32,
    /// `GlobalVariableCache::environment_binding_index` (u32).
    pub global_variable_cache_environment_binding_index: u32,
    /// `GlobalVariableCache::has_environment_binding_index` (u8).
    pub global_variable_cache_has_environment_binding: u32,
    /// The shape (cell pointer) of the cache entry of a `GlobalVariableCache`.
    pub global_variable_cache_shape: u32,
    /// The shape dictionary generation (u32) of the cache entry.
    pub global_variable_cache_dictionary_generation: u32,
    /// The property offset (u32) of the cache entry.
    pub global_variable_cache_property_offset: u32,
    /// Whether the cache entry writes a data property (bool).
    pub global_variable_cache_writes_data_property: u32,
    /// `ObjectPropertyIteratorCacheData::fast_path` (u8).
    pub property_iterator_fast_path: u32,
    /// `ObjectPropertyIteratorCacheData::shape` (cell pointer).
    pub property_iterator_shape: u32,
    /// `ObjectPropertyIteratorCacheData::shape_is_dictionary` (bool).
    pub property_iterator_shape_is_dictionary: u32,
    /// `ObjectPropertyIteratorCacheData::shape_dictionary_generation` (u32).
    pub property_iterator_shape_dictionary_generation: u32,
    /// `ObjectPropertyIteratorCacheData::receiver_has_magical_length` (bool).
    pub property_iterator_receiver_has_magical_length: u32,
    /// `ObjectPropertyIteratorCacheData::prototype_chain_needs_enumeration_check` (bool).
    pub property_iterator_prototype_chain_needs_enumeration_check: u32,
    /// `ObjectPropertyIteratorCacheData::indexed_property_count` (u32).
    pub property_iterator_indexed_property_count: u32,
    /// `ObjectPropertyIteratorCacheData::prototype_chain_validity` (cell pointer, may be null).
    pub property_iterator_prototype_chain_validity: u32,
    /// `ObjectPropertyIteratorCacheData::property_values.data`, the pointer to the first `Value`.
    pub property_iterator_property_values: u32,
    /// The size (u64) of `ObjectPropertyIteratorCacheData::property_values`.
    pub property_iterator_property_value_count: u32,
    /// `ObjectPropertyIteratorCacheData::property_offsets`, the pointer to the first `u32`, or null.
    pub property_iterator_property_offsets: u32,
    /// `ObjectPropertyIteratorFastPath::PlainNamed`.
    pub property_iterator_fast_path_plain_named: u8,
    /// `ObjectPropertyIteratorFastPath::PackedIndexed`.
    pub property_iterator_fast_path_packed_indexed: u8,
    /// Masks the tag bits off `PropertyLookupCache::data`, leaving the pointer to its most recently used entry.
    pub property_lookup_cache_data_pointer_mask: u64,
    /// `PropertyLookupCache::Entry::type` (u32).
    pub property_lookup_cache_entry_type: u32,
    /// `PropertyLookupCache::Entry::property_offset` (u32).
    pub property_lookup_cache_entry_property_offset: u32,
    /// `PropertyLookupCache::Entry::shape_dictionary_generation` (u32), in the four bytes after the type.
    pub property_lookup_cache_entry_dictionary_generation: u32,
    /// `PropertyLookupCache::Entry::writes_data_property` (bool).
    pub property_lookup_cache_entry_writes_data_property: u32,
    /// `PropertyLookupCache::Entry::shape` (cell pointer).
    pub property_lookup_cache_entry_shape: u32,
    /// `PropertyLookupCache::Entry::prototype` (cell pointer, may be null).
    pub property_lookup_cache_entry_prototype: u32,
    /// `PropertyLookupCache::Entry::prototype_chain_validity` (cell pointer, may be null).
    pub property_lookup_cache_entry_prototype_chain_validity: u32,
    /// `PropertyLookupCache::Entry::Type::GetMissingProperty`.
    pub property_lookup_cache_entry_type_get_missing_property: u32,
    /// `PropertyLookupCache::Entry::Type::AddOwnProperty`.
    pub property_lookup_cache_entry_type_add_own_property: u32,
    /// `PropertyLookupCache::Entry::Type::GetOwnProperty`.
    pub property_lookup_cache_entry_type_get_own_property: u32,
    /// `PropertyLookupCache::Entry::Type::ChangeOwnProperty`.
    pub property_lookup_cache_entry_type_change_own_property: u32,
    /// `PropertyLookupCache::Entry::Type::GetPropertyInPrototypeChain`.
    pub property_lookup_cache_entry_type_get_property_in_prototype_chain: u32,
    /// The mask that rounds the address of a cell down to its block, and
    /// where the block holds the class of its cells. A block of an allocator
    /// that classes share holds that class with `block_class_tail_tag` set,
    /// and each cell keeps its own class right after the
    /// `Class::type_info.cell_size` bytes of that class.
    pub cell_block_mask: u64,
    pub block_class_offset: u32,
    pub block_class_tail_tag: u64,
    pub class_cell_size: u32,
    /// `Class::object_methods`, or 0 if JIT code does not walk prototype
    /// chains.
    pub class_object_methods: u32,
    /// `ObjectMethods::internal_get_prototype_of`, which is null for objects
    /// whose prototype is the prototype of their shape.
    pub object_methods_get_prototype_of: u32,
    /// `ObjectMethods::internal_is_extensible`, which is null for objects
    /// whose [[IsExtensible]] is the ordinary one.
    pub object_methods_is_extensible: u32,
    /// `ObjectMethods::eligible_for_own_property_enumeration_fast_path`,
    /// which is null for objects that always are eligible.
    pub object_methods_property_enumeration_check: u32,
    /// The VM's shared lookup cache for named and keyed accesses, or 0
    /// if JIT code does not probe it. See
    /// `libjs_abi::keyed_property_cache` for the two hashes of a shape and name.
    pub keyed_lookup_cache_entries: u64,
    /// The VM's shared store cache, laid out and probed like the lookup
    /// cache. It records additions and changes to writable data properties.
    pub keyed_store_cache_entries: u64,
    /// The offsets of the name and enumerability in a shared entry. Its other
    /// fields have the same offsets as in a `PropertyLookupCacheEntry`.
    pub keyed_lookup_cache_name: u32,
    pub keyed_lookup_cache_enumerable: u32,
    /// The tag bits of `PropertyLookupCache::data` of a polymorphic cache,
    /// whose entries follow its most recently used one.
    pub property_lookup_cache_polymorphic_tag: u64,
    /// How many entries a polymorphic cache has.
    pub property_lookup_cache_polymorphic_entry_count: u32,
    /// `sizeof(PropertyLookupCache::Entry)`.
    pub property_lookup_cache_entry_size: u32,
    /// `PropertyLookupCache::Entry::key` (u64): the encoded key Value of a keyed access's entry.
    pub property_lookup_cache_entry_key: u32,
    /// `PropertyLookupCache::Entry::new_shape` (cell pointer): the shape an
    /// `AddOwnProperty` entry transitions to.
    pub property_lookup_cache_entry_new_shape: u32,
}
