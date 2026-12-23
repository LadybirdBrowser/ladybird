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
    /// NaN-boxed constant values, in constant slot order.
    pub constants: List<u64>,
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
    /// The `[[Environment]]` of `function`, which stays the same for the
    /// function's lifetime. Inlining candidates need no function
    /// environment, so it is the lexical and variable environment of their
    /// frames.
    pub environment: Option<CellId>,
    /// Object values of captured bindings at compile time. Each load must
    /// check the value before using it as a constant, since bindings and
    /// the environments of other closures sharing the executable may differ.
    pub captured_bindings: List<(EnvironmentCoordinate, GlobalValueSnapshot)>,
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
    /// The shape `NewObject` gives an object without a cached shape: an
    /// empty shape with `%Object.prototype%` of the executable's realm.
    pub new_object_shape: Option<ShapeSnapshot>,
    /// `%String.prototype%` of the executable's realm, where `GetById`
    /// looks up the properties of strings, which have no own properties
    /// besides `length` and their indices (that `GetById` never names).
    pub string_prototype: Option<CellId>,
    /// `%Number.prototype%` of the executable's realm, where `GetById`
    /// looks up the properties of numbers, which have no own properties.
    pub number_prototype: Option<CellId>,
    /// `%Boolean.prototype%` of the executable's realm, where `GetById`
    /// looks up the properties of booleans, which have no own properties,
    /// if the realm created it. Booleans take the slow path otherwise.
    pub boolean_prototype: Option<CellId>,
    /// The shapes object literals reached before (`NewObject` with a cache
    /// index creates its object with that shape if there is one), indexed
    /// like `Executable::object_shape_caches`.
    pub object_shape_caches: List<Option<ShapeSnapshot>>,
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

/// The value of a global variable when the snapshot was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlobalValueSnapshot {
    /// The NaN-boxed value.
    pub bits: u64,
    /// The value's cell, for values that are cells, which code that folds
    /// the value embeds.
    pub cell: Option<CellId>,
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
/// as it has `shape` (which has no `@@hasInstance` property, and has
/// `%Function.prototype%` as its prototype), with its `prototype` data
/// property at `prototype_offset`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrdinaryHasInstanceSnapshot {
    pub shape: CellId,
    /// For dictionary shapes, the generation the shape must still have.
    pub dictionary_generation: Option<u32>,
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

/// A shape objects can be created with. Code that does so embeds it and must
/// list it in `CompiledCode::embedded_cells`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShapeSnapshot {
    pub shape: CellId,
    /// How many named properties objects of this shape have. JIT code can
    /// only allocate an object itself if they fit a size class
    /// (`ObjectAllocationInfo::size_class_for()`).
    pub property_count: u32,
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

// NB: The bits of the interpreter's feedback below are those of
//     `Libraries/LibJS/Rust/src/layout/feedback.rs`, which
//     `jit/runtime_info.rs` checks.

/// `arith_feedback` bits: the kinds of operands an instruction saw.
pub mod arith_feedback {
    pub const INT32: u8 = 1 << 0;
    pub const DOUBLE: u8 = 1 << 1;
    /// A result that is not an int32 on the path int32 operands take.
    pub const INT32_OVERFLOW: u8 = 1 << 2;
    /// Int32 operands, which `INT32_OVERFLOW` implies.
    pub const SAW_INT32: u8 = INT32 | INT32_OVERFLOW;
    pub const STRING: u8 = 1 << 3;
    pub const BIG_INT: u8 = 1 << 4;
    /// Operands that are no numbers, strings or bigints.
    pub const OTHER: u8 = 1 << 5;
    /// Equality comparisons where both operands are objects.
    pub const OBJECT_PAIR: u8 = 1 << 6;
    /// Boolean operands of arithmetic and bitwise operations, which `OTHER`
    /// does not include there.
    pub const BOOLEAN: u8 = 1 << 7;
    pub const NON_NUMERIC: u8 = STRING | BIG_INT | OTHER | OBJECT_PAIR | BOOLEAN;
    /// Operands that strict equality compares by their bits.
    pub const IDENTITY_COMPARABLE: u8 = OTHER | OBJECT_PAIR | BOOLEAN;
}

/// `value_feedback` bits: the types of the values an instruction produced.
pub mod value_feedback {
    pub const INT32: u16 = 1 << 2;
}

/// `call_feedback_flags` bits.
pub mod call_feedback_flags {
    pub const POLYMORPHIC: u8 = 1 << 0;
    /// The calls the callee forwarded went to closures of one function, the
    /// forwarded target being the first.
    pub const FORWARDED_CLOSURES: u8 = 1 << 4;
}

/// `keyed_feedback_bits` bits: the keys and elements a keyed access saw.
pub mod keyed_feedback_bits {
    pub const INT32_INDEX: u32 = 1 << 0;
    pub const STRING_KEY: u32 = 1 << 1;
    pub const SYMBOL_KEY: u32 = 1 << 2;
    pub const OTHER_KEY: u32 = 1 << 3;
    pub const KEY_KINDS_MASK: u32 = 0x1f;
    pub const PACKED: u32 = 1 << 5;
    pub const HOLEY: u32 = 1 << 6;
    pub const OTHER_ELEMENTS: u32 = 1 << 7;
    pub const OUT_OF_BOUNDS: u32 = 1 << 8;
    pub const TYPED_ARRAY_SHIFT: u32 = 9;
    /// Runtime kind IDs can have gaps between the kinds supported by the JIT.
    pub const TYPED_ARRAY_MASK: u32 = MAGICAL_LENGTH - (1 << TYPED_ARRAY_SHIFT);
    /// GetLength receivers with the array's magical length property.
    pub const MAGICAL_LENGTH: u32 = 1 << 24;
    pub const DIRECT_INDEXED_GETTER: u32 = 1 << 25;
    /// The kinds of iterators that `GetIterator` got, in the keyed
    /// feedback slot it shares with the `IteratorStep` and
    /// `IteratorNextUnpack` instructions that step them, and arrays it
    /// iterates in fast array mode without an iterator.
    pub const ARRAY_ITERATOR: u32 = 1 << 26;
    pub const MAP_ITERATOR: u32 = 1 << 27;
    pub const SET_ITERATOR: u32 = 1 << 28;
    pub const STRING_ITERATOR: u32 = 1 << 29;
    pub const OTHER_ITERATOR: u32 = 1 << 30;
    pub const FAST_ARRAY_MODE: u32 = 1 << 31;
    pub const ITERATOR_KINDS_MASK: u32 =
        ARRAY_ITERATOR | MAP_ITERATOR | SET_ITERATOR | STRING_ITERATOR | OTHER_ITERATOR | FAST_ARRAY_MODE;
    /// `GetIterator` got an iterator that was the iterable itself, like an
    /// array iterator that a for-of loop iterates. `GetIterator` records no
    /// keys, so this shares its bit with `INT32_INDEX`.
    pub const ITERATED_ITERATOR: u32 = 1 << 0;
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
    pub fn native_call_of_generic_call(&self) -> Option<(NativeCallTarget, Option<CellId>)> {
        if let Some(native) = self.native_call.filter(|native| native.entry.is_some()) {
            return Some((native, None));
        }
        let call_function = self.function_prototype_call_target()?;
        let native = self
            .forwarded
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
    pub direct_call: Option<DirectCallTarget>,
    /// `target`, if it is a raw native function. JIT code can call it directly if it has an `entry`, and can replace
    /// a call of it with an intrinsic either way.
    pub native_call: Option<NativeCallTarget>,
    /// How `target` forwarded the calls of this site, if it always forwarded
    /// them the same way to the same function.
    pub forwarded: Option<ForwardedCallSnapshot>,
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
    /// For bound functions that are inlining candidates: the bound `this`, as
    /// a NaN-boxed value, and where the bound arguments start in
    /// `FeedbackSnapshot::bound_arguments`, and how many there are.
    pub bound_this: u64,
    pub bound_arguments_start: u32,
    pub bound_argument_count: u32,
    /// `target`, if it is a raw native function, for calls forwarded through
    /// `Function.prototype.call` and callbacks, which JIT code can make
    /// directly if it has an `entry` (see `Op::CallNative`).
    pub native_call: Option<NativeCallTarget>,
    /// For callbacks: `target`, if JIT code can call it directly.
    pub direct_call: Option<DirectCallTarget>,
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

/// A `DeclarativeEnvironment` for `CreateLexicalEnvironment` or `CreateVariableEnvironment`.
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
}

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
    /// Too many shapes. `entries` holds only the most recently used one, or
    /// none for a keyed access that saw too many keys to cache at all.
    Megamorphic,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PropertyCacheSnapshot {
    pub kind: PropertyCacheKind,
    /// The non-empty entries.
    pub entries: List<PropertyCacheEntrySnapshot>,
    /// The method the cache only ever found for strings or for numbers, if it did (see `PrimitiveMethodSnapshot`).
    pub primitive_method: Option<PrimitiveMethodSnapshot>,
}

/// The primitives whose methods compiled code takes as constants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrimitiveReceiver {
    String,
    Number,
}

/// The object (such as a method) that the prototype of the primitives of `receiver` (`%String.prototype%` or
/// `%Number.prototype%`) holds in the property a cache only ever looked up for such primitives, which have no own
/// properties that `GetById` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrimitiveMethodSnapshot {
    pub receiver: PrimitiveReceiver,
    pub method: CellId,
    /// Which intrinsic `method` is, if it is one the compiler knows.
    pub intrinsic: Option<Intrinsic>,
    /// The `WatchpointSet` cell that stays valid while the prototype keeps `method` in the property and its shape
    /// (see `Shape::watch_slot_for_replacements()` in the runtime).
    pub watchpoint: CellId,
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
    pub prototype_property_direct_call: Option<DirectCallTarget>,
    /// The `WatchpointSet` cell that stays valid while `prototype` keeps
    /// `prototype_property` in the property and its shape (see
    /// `Shape::watch_slot_for_replacements()` in the runtime), if there is
    /// one: code that depends on it takes the property as a constant
    /// without checking it.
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
    /// The offset in the receiver of an engine-private cached getter value,
    /// if its shape already contains one. The accessor and prototype chain
    /// must still be checked before using it.
    pub cached_value_offset: Option<u32>,
    pub function: CellId,
    /// Which intrinsic the function is, if it is one the compiler knows.
    pub intrinsic: Option<Intrinsic>,
    /// The index in `Snapshot::executables` of the function's executable,
    /// if it is an inlining candidate.
    pub inline_executable: Option<u32>,
    /// The function as a raw native function that JIT code may call
    /// directly, if it is one.
    pub native: Option<NativeCallTarget>,
}

/// Built-in functions the compiler recognizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Intrinsic {
    /// `Function.prototype.apply`.
    FunctionPrototypeApply,
    /// `Function.prototype.call`.
    FunctionPrototypeCall,
    /// `Function.prototype.bind`.
    FunctionPrototypeBind,
    /// `Function.prototype.toString`.
    FunctionPrototypeToString,
    /// `Reflect.apply`.
    ReflectApply,
    /// `Reflect.construct`.
    ReflectConstruct,
    /// `Array.isArray`.
    ArrayIsArray,
    /// `Array.of`.
    ArrayOf,
    /// `BigInt`, the function, called.
    BigIntConstructor,
    /// `BigInt.asIntN`.
    BigIntAsIntN,
    /// `BigInt.asUintN`.
    BigIntAsUintN,
    /// `Array.prototype.concat` with one argument.
    ArrayPrototypeConcat,
    /// `Array.prototype.push`.
    ArrayPrototypePush,
    /// `Array.prototype.includes`.
    ArrayPrototypeIncludes,
    /// `Array.prototype.indexOf`.
    ArrayPrototypeIndexOf,
    /// `Array.prototype.join`.
    ArrayPrototypeJoin,
    /// `Array.prototype.pop`.
    ArrayPrototypePop,
    /// `Array.prototype.shift`.
    ArrayPrototypeShift,
    /// `Array.prototype.slice`.
    ArrayPrototypeSlice,
    /// `Array.prototype.splice`.
    ArrayPrototypeSplice,
    /// `Array.prototype.unshift` with one argument.
    ArrayPrototypeUnshift,
    /// `Array.prototype.reverse`.
    ArrayPrototypeReverse,
    /// `ArraySpeciesCreate(originalArray, length)` of the builtins written
    /// in JavaScript, like `Array.prototype.map`.
    ArraySpeciesCreate,
    /// `Object.is`.
    ObjectIs,
    /// `Object.keys`.
    ObjectKeys,
    /// `Object.keys` when only the length of the result is needed.
    ObjectKeysLength,
    /// `Object.values`.
    ObjectValues,
    /// `Object.entries`.
    ObjectEntries,
    /// `Object.getPrototypeOf` and `Reflect.getPrototypeOf`, which agree
    /// for objects.
    GetPrototypeOf,
    /// `Object.create`.
    ObjectCreate,
    /// `Object.assign` with at most one source.
    ObjectAssign,
    /// `Object.getOwnPropertyNames`.
    ObjectGetOwnPropertyNames,
    /// `Object.getOwnPropertySymbols`.
    ObjectGetOwnPropertySymbols,
    /// `Object.getOwnPropertyDescriptor`.
    ObjectGetOwnPropertyDescriptor,
    /// `Object.defineProperty`.
    ObjectDefineProperty,
    /// `Reflect.defineProperty`.
    ReflectDefineProperty,
    /// `Object.prototype.hasOwnProperty`.
    ObjectPrototypeHasOwnProperty,
    /// `Object.prototype.isPrototypeOf`.
    ObjectPrototypeIsPrototypeOf,
    /// The getter of `Object.prototype.__proto__`.
    ObjectPrototypeProtoGetter,
    /// `Object.prototype.toString`.
    ObjectPrototypeToString,
    /// `Object.hasOwn`.
    ObjectHasOwn,
    /// `Reflect.has`.
    ReflectHas,
    /// `Reflect.ownKeys`.
    ReflectOwnKeys,
    /// `Reflect.get`.
    ReflectGet,
    /// `Error.isError`.
    ErrorIsError,
    /// `Object.isExtensible`.
    ObjectIsExtensible,
    /// `Reflect.isExtensible`.
    ReflectIsExtensible,
    /// `Object.isFrozen`.
    ObjectIsFrozen,
    /// `Object.isSealed`.
    ObjectIsSealed,
    /// `String.fromCharCode`.
    StringFromCharCode,
    /// `String.fromCodePoint`.
    StringFromCodePoint,
    /// `String`, the constructor, called as a function.
    StringConstructor,
    /// `new String(string)` of a string: the String object of the string,
    /// as the String constructor (the `this` value) makes it in its realm,
    /// being its own NewTarget. No call site names it.
    NewStringObject,
    /// `Map`, the constructor, which JIT code only constructs.
    MapConstructor,
    /// `Set`, the constructor, which JIT code only constructs.
    SetConstructor,
    /// `WeakMap`, the constructor, which JIT code only constructs.
    WeakMapConstructor,
    /// `WeakSet`, the constructor, which JIT code only constructs.
    WeakSetConstructor,
    /// `new Map()`: a new empty Map, as the Map constructor (the `this`
    /// value) makes it in its realm, being its own NewTarget. No call site
    /// names it, nor the three like it.
    NewMap,
    /// `new Set()`, like `NewMap`.
    NewSet,
    /// `new WeakMap()`, like `NewMap`.
    NewWeakMap,
    /// `new WeakSet()`, like `NewMap`.
    NewWeakSet,
    /// `Proxy`, the constructor, which only constructs.
    ProxyConstructor,
    /// `new Proxy(target, handler)`: the proxy that ProxyCreate makes of an
    /// object target and handler. No call site names it.
    NewProxy,
    /// `Array`, the constructor, called as a function.
    ArrayConstructor,
    /// `Object`, the constructor, called as a function.
    ObjectConstructor,
    /// `Number`, the constructor, called as a function.
    NumberConstructor,
    /// `Number.prototype.toString`.
    NumberPrototypeToString,
    /// `Number.prototype.toFixed`.
    NumberPrototypeToFixed,
    /// `Number.prototype.toPrecision`.
    NumberPrototypeToPrecision,
    /// `Number.prototype.toExponential`.
    NumberPrototypeToExponential,
    /// `isNaN`.
    GlobalIsNaN,
    /// `Number.isNaN`.
    NumberIsNaN,
    /// `isFinite`.
    GlobalIsFinite,
    /// `Number.isFinite`.
    NumberIsFinite,
    /// `Number.isInteger`.
    NumberIsInteger,
    /// `Number.isSafeInteger`.
    NumberIsSafeInteger,
    /// `parseInt`, which is also `Number.parseInt`.
    GlobalParseInt,
    /// Steps 2 to 16 of `parseInt(string, radix)`, of a string (the `this`
    /// value) and an int32 radix, which parse the string. No call site
    /// names it.
    ParseIntOfString,
    /// `Boolean`, the constructor, called as a function.
    BooleanConstructor,
    /// `Symbol`, called as a function (constructing it throws).
    SymbolConstructor,
    /// `Symbol.prototype.toString`.
    SymbolPrototypeToString,
    /// `RegExp`, the constructor, called as a function. Constructs of it
    /// use `NewRegExpObject`.
    RegExpConstructor,
    /// `new RegExp(pattern, flags)` of a string pattern and string or
    /// absent flags: the RegExp object the RegExp constructor (the `this`
    /// value) makes, being its own NewTarget. No call site names it.
    NewRegExpObject,
    /// The getter of `%TypedArray%.prototype.length`.
    TypedArrayPrototypeLength,
    /// `Math.max`.
    MathMax,
    /// `Math.min`.
    MathMin,
    /// `Math.imul`.
    MathImul,
    /// `String.prototype.indexOf`.
    StringPrototypeIndexOf,
    /// `String.prototype.toLowerCase`.
    StringPrototypeToLowerCase,
    /// `String.prototype.toUpperCase`.
    StringPrototypeToUpperCase,
    /// `String.prototype.lastIndexOf`.
    StringPrototypeLastIndexOf,
    /// `String.prototype.includes`.
    StringPrototypeIncludes,
    /// `String.prototype.startsWith`.
    StringPrototypeStartsWith,
    /// `String.prototype.endsWith`.
    StringPrototypeEndsWith,
    /// `String.prototype.slice`.
    StringPrototypeSlice,
    /// `String.prototype.substring`.
    StringPrototypeSubstring,
    /// `String.prototype.substr`.
    StringPrototypeSubstr,
    /// `String.prototype.trim`.
    StringPrototypeTrim,
    /// `String.prototype.trimStart`.
    StringPrototypeTrimStart,
    /// `String.prototype.trimEnd`.
    StringPrototypeTrimEnd,
    /// `String.prototype.valueOf`, and `String.prototype.toString`, which
    /// takes the same steps: returns its `this` value where it is a string.
    StringPrototypeValueOf,
    /// `String.prototype.concat`.
    StringPrototypeConcat,
    /// `String.prototype.padStart`.
    StringPrototypePadStart,
    /// `String.prototype.padEnd`.
    StringPrototypePadEnd,
    /// `String.prototype.localeCompare`.
    StringPrototypeLocaleCompare,
    /// `String.prototype.toLocaleLowerCase`.
    StringPrototypeToLocaleLowerCase,
    /// `String.prototype.toLocaleUpperCase`.
    StringPrototypeToLocaleUpperCase,
    /// `String.prototype.match`.
    StringPrototypeMatch,
    /// `String.prototype.search`.
    StringPrototypeSearch,
    /// `String.prototype.matchAll`.
    StringPrototypeMatchAll,
    /// `String.prototype.replace`.
    StringPrototypeReplace,
    /// `String.prototype.replaceAll`.
    StringPrototypeReplaceAll,
    /// `String.prototype.split`.
    StringPrototypeSplit,
    /// `RegExp.prototype.exec`.
    RegExpPrototypeExec,
    /// `RegExp.prototype.test`.
    RegExpPrototypeTest,
    /// The getter of a flag of `RegExp.prototype`, like `global`.
    RegExpPrototypeFlag(RegExpFlag),
    /// The getter of a field of a Temporal object (see `TemporalField`), like `Temporal.PlainTime.prototype.hour`.
    TemporalGetter(TemporalField),
    /// `RegExp.prototype[@@match]`.
    RegExpPrototypeSymbolMatch,
    /// `RegExp.prototype[@@search]`.
    RegExpPrototypeSymbolSearch,
    /// `RegExp.prototype[@@replace]`.
    RegExpPrototypeSymbolReplace,
    /// `RegExp.prototype[@@split]`.
    RegExpPrototypeSymbolSplit,
    /// `RegExp.prototype[@@matchAll]`.
    RegExpPrototypeSymbolMatchAll,
    /// `Map.prototype.get`.
    MapPrototypeGet,
    /// `Map.prototype.has`.
    MapPrototypeHas,
    /// `Map.prototype.set`.
    MapPrototypeSet,
    /// `Map.prototype.delete`.
    MapPrototypeDelete,
    /// `Set.prototype.has`.
    SetPrototypeHas,
    /// `Set.prototype.add`.
    SetPrototypeAdd,
    /// `Set.prototype.delete`.
    SetPrototypeDelete,
    /// `WeakMap.prototype.get`.
    WeakMapPrototypeGet,
    /// `WeakMap.prototype.has`.
    WeakMapPrototypeHas,
    /// `WeakMap.prototype.set`.
    WeakMapPrototypeSet,
    /// `WeakSet.prototype.has`.
    WeakSetPrototypeHas,
    /// `WeakSet.prototype.add`.
    WeakSetPrototypeAdd,
    /// The getter of `Map.prototype.size`.
    MapPrototypeSize,
    /// The getter of `Set.prototype.size`.
    SetPrototypeSize,
    /// The getter of `%TypedArray%.prototype.byteLength`.
    TypedArrayPrototypeByteLength,
    /// The getter of `%TypedArray%.prototype.byteOffset`.
    TypedArrayPrototypeByteOffset,
    /// The getter of `DataView.prototype.buffer`.
    DataViewPrototypeBuffer,
    /// The getter of `DataView.prototype.byteLength`.
    DataViewPrototypeByteLength,
    /// The getter of `DataView.prototype.byteOffset`.
    DataViewPrototypeByteOffset,
    /// The getter of `ArrayBuffer.prototype.byteLength`.
    ArrayBufferPrototypeByteLength,
    /// The getter of `SharedArrayBuffer.prototype.byteLength`.
    SharedArrayBufferPrototypeByteLength,
    /// The getter of `%TypedArray%.prototype.buffer`.
    TypedArrayPrototypeBuffer,
    /// The getter of `%TypedArray%.prototype[@@toStringTag]`.
    TypedArrayPrototypeToStringTag,
    /// `%TypedArray%.prototype.set`.
    TypedArrayPrototypeSet,
    /// `%TypedArray%.prototype.fill`.
    TypedArrayPrototypeFill,
    /// `%TypedArray%.prototype.subarray`.
    TypedArrayPrototypeSubarray,
    /// `ArrayBuffer.isView`.
    ArrayBufferIsView,
    /// `Promise.prototype.then`.
    PromisePrototypeThen,
    /// `Promise.prototype.catch`.
    PromisePrototypeCatch,
    /// `Promise.prototype.finally`.
    PromisePrototypeFinally,
    /// `Promise.resolve`.
    PromiseResolve,
    /// `ArrayBuffer`, the constructor, which JIT code only constructs.
    ArrayBufferConstructor,
    /// `SharedArrayBuffer`, the constructor, which JIT code only constructs.
    SharedArrayBufferConstructor,
    /// `new ArrayBuffer(length)` of the ArrayBuffer constructor (the `this`
    /// value) and an int32 length: the buffer that it constructs in its
    /// realm, being its own NewTarget. No call site names it.
    NewArrayBuffer,
    /// `new SharedArrayBuffer(length)`, like `NewArrayBuffer`.
    NewSharedArrayBuffer,
    /// The constructor of a typed array class, like `Uint8Array`.
    TypedArrayConstructor,
    /// `new T(length)` of a typed array constructor `T` (the `this` value)
    /// and an int32 length: the typed array that `T` constructs in its
    /// realm, being its own NewTarget. No call site names it.
    NewTypedArray,
    /// `DataView.prototype.getFloat16`, of a byte index and a byte order
    /// (see `GraphBuilder::build_data_view_access()`).
    DataViewPrototypeGetFloat16,
    /// `DataView.prototype.getBigInt64`, like `DataViewPrototypeGetFloat16`.
    DataViewPrototypeGetBigInt64,
    /// `DataView.prototype.getBigUint64`, like `DataViewPrototypeGetFloat16`.
    DataViewPrototypeGetBigUint64,
    /// `DataView.prototype.setFloat16`, of a byte index, a value and a
    /// byte order (see `GraphBuilder::build_data_view_access()`).
    DataViewPrototypeSetFloat16,
    /// `DataView.prototype.setBigInt64`, like `DataViewPrototypeSetFloat16`.
    DataViewPrototypeSetBigInt64,
    /// `DataView.prototype.setBigUint64`, like `DataViewPrototypeSetFloat16`.
    DataViewPrototypeSetBigUint64,
    /// `%MapIteratorPrototype%.next`.
    MapIteratorPrototypeNext,
    /// `%SetIteratorPrototype%.next`.
    SetIteratorPrototypeNext,
    /// `%StringIteratorPrototype%.next`.
    StringIteratorPrototypeNext,
    /// `%RegExpStringIteratorPrototype%.next`.
    RegExpStringIteratorPrototypeNext,
    /// The step of `IteratorStep` and `IteratorNextUnpack` of a Map iterator
    /// (the `this` value) whose next method is the builtin one, which the
    /// runtime takes without calling the method: the value of the step,
    /// without an iterator result object. No call site names it, nor those
    /// of Set and String iterators below.
    MapIteratorStep,
    /// The step of a Set iterator, like `MapIteratorStep`.
    SetIteratorStep,
    /// The step of a String iterator, like `MapIteratorStep`.
    StringIteratorStep,
    /// `GetIterator` of a string (the `this` value) whose iterator is the
    /// String iterator that the builtin `%String.prototype%[@@iterator]`
    /// of the realm makes, with the builtin next method of the realm, which
    /// the runtime makes without calling any method. No call site names it.
    GetStringIterator,
    /// `GetIterator` of a value (the `this` value) whose iterator is a Map
    /// iterator of the realm with the builtin next method of the realm, which
    /// the runtime gets without calling any method: a new one of a Map, or a
    /// Map iterator itself. No call site names it, nor those of Set and array
    /// iterators below.
    GetMapIterator,
    /// `GetIterator` of a value whose iterator is a Set iterator, like
    /// `GetMapIterator`.
    GetSetIterator,
    /// `GetIterator` of an array iterator, which gets itself, like
    /// `GetMapIterator`.
    GetArrayIterator,
    /// `Map.prototype.entries`, which is also `Map.prototype[@@iterator]`.
    MapPrototypeEntries,
    /// `Map.prototype.keys`.
    MapPrototypeKeys,
    /// `Map.prototype.values`.
    MapPrototypeValues,
    /// `Set.prototype.values`, which is also `Set.prototype.keys` and
    /// `Set.prototype[@@iterator]`.
    SetPrototypeValues,
    /// `Set.prototype.entries`.
    SetPrototypeEntries,
    /// `Array.prototype.entries`.
    ArrayPrototypeEntries,
    /// `Array.prototype.keys`.
    ArrayPrototypeKeys,
    /// `Array.prototype.values`, which is also `Array.prototype[@@iterator]`.
    ArrayPrototypeValues,
    /// `%TypedArray%.prototype.entries`.
    TypedArrayPrototypeEntries,
    /// `%TypedArray%.prototype.keys`.
    TypedArrayPrototypeKeys,
    /// `%TypedArray%.prototype.values`, which is also
    /// `%TypedArray%.prototype[@@iterator]`.
    TypedArrayPrototypeValues,
    /// A builtin that returns its `this` value and does nothing else:
    /// `%IteratorPrototype%[@@iterator]`,
    /// `%AsyncIteratorPrototype%[@@asyncIterator]`, and the `@@species`
    /// getter of `Array`, `ArrayBuffer`, `SharedArrayBuffer`,
    /// `%TypedArray%`, `Map`, `Set`, `Promise` and `RegExp`, which is one
    /// function.
    ReturnsThisValue,
    /// `console.assert`, which does nothing where its condition is truthy.
    ConsoleAssert,
    /// `Object.prototype.valueOf`, which returns its `this` value where it is
    /// an object.
    ObjectPrototypeValueOf,
    /// `Number.prototype.valueOf`, which returns its `this` value where it is
    /// a number.
    NumberPrototypeValueOf,
    /// `Boolean.prototype.valueOf`, which returns its `this` value where it
    /// is a boolean.
    BooleanPrototypeValueOf,
    /// `Date.now`.
    DateNow,
    /// `Date.prototype.getTime`, which is `Date.prototype.valueOf` too.
    DatePrototypeGetTime,
    /// A getter of `Date.prototype` (but `getTime`).
    DatePrototypeGetter(DateGetter),
    /// `Date.prototype.setTime`.
    DatePrototypeSetTime,
    /// `Date.parse`.
    DateParse,
    /// `Date`, the constructor, constructing.
    DateConstructor,
    /// The Date object of a time value (the argument) that the Date
    /// constructor (the `this` value) makes in its realm, being its own
    /// NewTarget: the last steps of `new Date()` and `new Date(number)`.
    /// No call site names it.
    NewDateObject,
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

/// A `this` value or argument of a builtin whose runtime helper JIT code
/// calls (see `HelperCall`), which the code checks to be of its kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelperOperand {
    /// Any value, which the helper checks itself.
    Value,
    /// Any value like `Value`, or the empty value where the call passes no
    /// such argument.
    OptionalValue,
    /// A string, as a tagged value.
    String,
    /// A value that is not an object, as a tagged value. Objects take the
    /// slow path without a call of the helper.
    Primitive,
    /// An object with packed indexed storage or none, and nothing that
    /// interferes with indexed access (`ElementsKind::Packed`), as a tagged
    /// value. Other values take the slow path without a call of the helper.
    PackedElements,
    /// Like `PackedElements`, an array whose shape has the realm's
    /// `%Array.prototype%` as its prototype and no named properties, so that
    /// it has no own constructor, as a tagged value. Other values take the
    /// slow path without a call of the helper.
    PackedArrayWithoutNamedProperties,
    /// An int32, as a `Repr::Int32`. Calls that pass no such argument pass
    /// `absent` instead, which the builtin treats the same, or else go to
    /// the slow path if there is none.
    Int32 { absent: Option<i32> },
    /// The arguments from this one on, as many as the call passes (maybe
    /// none), as tagged values. JIT code puts them on the native stack,
    /// where the garbage collector sees them, and passes their address and
    /// their count (a u32) in place of this operand. Only the last operand
    /// may be one.
    Values,
}

/// What the runtime helper of a builtin returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelperResult {
    /// An int32, in the low 32 bits.
    Int32,
    /// 0 or 1.
    Bool,
    /// A tagged string.
    String,
    /// A tagged value, or the empty value where the helper declined,
    /// having done nothing observable: the slow path makes the call then.
    Value,
    /// A tagged value that the helper looked up without making a cell or
    /// writing anything, like `Map.prototype.get`, or the empty value where
    /// it declined, which it only does for calls the builtin throws for,
    /// and for rare ones whose steps it does not take, like
    /// `Object.getPrototypeOf` of a primitive or a proxy.
    /// The code exits there instead of running the slow path, unless such
    /// an exit happened before, so that no call of other code keeps the
    /// lookup in its loop.
    Lookup,
}

/// How JIT code calls a builtin through its runtime helper, without a
/// native frame, for operands of the kinds it checks: `u64 helper(VM*,
/// receiver, arguments...)`, which runs no code, reads and writes only the
/// locations listed, may allocate, and runs in the realm of the calling
/// code, so only calls of the builtin of that realm use it. A helper that
/// writes `SHAPES` moves objects off their shapes, which may invalidate the
/// calling code (see `Dependency::StableShape`). Arguments past those
/// listed are ignored. For a variadic builtin the builder must check the
/// argument count before using the helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HelperCall {
    pub receiver: HelperOperand,
    pub arguments: &'static [HelperOperand],
    pub result: HelperResult,
    pub reads: Locations,
    pub writes: Locations,
}

impl HelperCall {
    /// The first input that a last operand of `HelperOperand::Values` takes,
    /// if there is one. The inputs are the receiver, then the arguments.
    pub fn values_input(&self) -> Option<usize> {
        (self.arguments.last() == Some(&HelperOperand::Values)).then_some(self.arguments.len())
    }
}

impl HelperOperand {
    pub fn repr(self) -> crate::code::Repr {
        match self {
            HelperOperand::Value
            | HelperOperand::OptionalValue
            | HelperOperand::String
            | HelperOperand::Primitive
            | HelperOperand::PackedElements
            | HelperOperand::PackedArrayWithoutNamedProperties
            | HelperOperand::Values => crate::code::Repr::Tagged,
            HelperOperand::Int32 { .. } => crate::code::Repr::Int32,
        }
    }
}

impl HelperResult {
    pub fn repr(self) -> crate::code::Repr {
        match self {
            HelperResult::Int32 => crate::code::Repr::Int32,
            HelperResult::Bool => crate::code::Repr::Bool,
            HelperResult::String | HelperResult::Value | HelperResult::Lookup => crate::code::Repr::Tagged,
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

impl Intrinsic {
    /// Whether the builtin returns its `this` value, for `this` values of a
    /// kind at least: any value for `ReturnsThisValue`, objects for
    /// `Object.prototype.valueOf`, and the primitives of their kind for the
    /// `valueOf` of `Number.prototype`, `Boolean.prototype` and
    /// `String.prototype`, which take other steps for wrapper objects and
    /// throw for other values.
    pub fn returns_this_value(self) -> bool {
        matches!(
            self,
            Intrinsic::ReturnsThisValue
                | Intrinsic::ObjectPrototypeValueOf
                | Intrinsic::NumberPrototypeValueOf
                | Intrinsic::BooleanPrototypeValueOf
                | Intrinsic::StringPrototypeValueOf
        )
    }

    /// How JIT code calls the builtin through its runtime helper, if it
    /// does.
    pub const fn helper_call(self) -> Option<HelperCall> {
        use HelperOperand::Int32;
        use HelperOperand::String;
        const fn call(arguments: &'static [HelperOperand], result: HelperResult) -> HelperCall {
            HelperCall {
                receiver: String,
                arguments,
                result,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }
        }
        // NB: Positions and ends past the end of the string clamp to its
        //     length, like the ones absent arguments stand for.
        const START: HelperOperand = Int32 { absent: Some(0) };
        const END: HelperOperand = Int32 { absent: Some(i32::MAX) };
        match self {
            // NB: Like `ObjectKeys`, whose shape the helper reads the keys
            //     from too. The index keys come from the elements.
            Intrinsic::ObjectGetOwnPropertyNames
            | Intrinsic::ObjectGetOwnPropertySymbols
            | Intrinsic::ReflectOwnKeys => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value],
                result: HelperResult::Value,
                reads: Locations::SHAPES.union(Locations::ELEMENTS_AND_COUNTS),
                writes: Locations::NONE,
            }),
            Intrinsic::ObjectKeys | Intrinsic::ObjectKeysLength => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value],
                result: if matches!(self, Intrinsic::ObjectKeysLength) {
                    HelperResult::Int32
                } else {
                    HelperResult::Value
                },
                reads: Locations::SHAPES.union(Locations::ELEMENTS_AND_COUNTS),
                writes: Locations::NONE,
            }),
            // NB: The helpers decline for values that are no objects, which
            //     the builtins convert, and for objects whose shapes and
            //     storage do not hold all their own properties as data
            //     properties, whose values the builtins may read through
            //     getters and proxy traps.
            Intrinsic::ObjectValues | Intrinsic::ObjectEntries => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value],
                result: HelperResult::Value,
                reads: Locations::NAMED.union(Locations::ELEMENTS_AND_COUNTS),
                writes: Locations::NONE,
            }),
            // NB: The helper declines for values that are no objects, for
            //     which one builtin throws and the other converts them, and
            //     for objects without the ordinary [[GetPrototypeOf]], whose
            //     builtins run other code.
            Intrinsic::GetPrototypeOf => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value],
                result: HelperResult::Lookup,
                reads: Locations::SHAPES,
                writes: Locations::NONE,
            }),
            // NB: The first object that inherits from an object makes the
            //     shape of that object a prototype shape, and the transition
            //     to the shape of objects with that prototype leaves the
            //     realm's empty object shape unstable.
            Intrinsic::ObjectCreate => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value, HelperOperand::OptionalValue],
                result: HelperResult::Value,
                reads: Locations::SHAPES,
                writes: Locations::SHAPES,
            }),
            // NB: The helper declines for an object key, where the object
            //     lacks the ordinary internal methods, and where the realm
            //     has not made the shape of the descriptor object yet. It reads a property and makes an
            //     object, which changes nothing that compiled code caches.
            Intrinsic::ObjectGetOwnPropertyDescriptor => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value; 2],
                result: HelperResult::Value,
                reads: Locations::NAMED.union(Locations::ELEMENTS_AND_COUNTS),
                writes: Locations::NONE,
            }),
            // NB: The helpers decline, before they define anything, where the
            //     fields of the attributes are not data properties of
            //     objects with the ordinary lookups, or the target lacks the
            //     ordinary internal methods. Defining changes shapes and
            //     slots.
            Intrinsic::ObjectDefineProperty | Intrinsic::ReflectDefineProperty => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value; 3],
                result: HelperResult::Value,
                reads: Locations::NAMED,
                writes: Locations::NAMED,
            }),
            // NB: The helper declines, before it copies anything, where the
            //     target does not take all properties of the source in one
            //     go (see `ObjectCreate`). Copying changes the shape of the
            //     target without a transition, and keeps a copy plan, with
            //     the shapes it makes, on the shape of the source.
            Intrinsic::ObjectAssign => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value, HelperOperand::OptionalValue],
                result: HelperResult::Value,
                reads: Locations::NAMED.union(Locations::ELEMENT_COUNTS),
                writes: Locations::NAMED,
            }),
            // NB: The helper declines where binding may run other code. The
            //     first bound function of a realm makes the shape of bound
            //     functions, and one of a target with another prototype than
            //     %Function.prototype% the shape of functions with it (see
            //     `ObjectCreate`).
            Intrinsic::FunctionPrototypeBind => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::OptionalValue, HelperOperand::Values],
                result: HelperResult::Value,
                reads: Locations::NAMED,
                writes: Locations::SHAPES,
            }),
            // NB: Like `GetPrototypeOf`, of the `this` value, for which the
            //     getter converts primitives to objects.
            Intrinsic::ObjectPrototypeProtoGetter => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[],
                result: HelperResult::Lookup,
                reads: Locations::SHAPES,
                writes: Locations::NONE,
            }),
            // NB: The helper declines for values that are no functions, for
            //     which the builtin throws. The source text of a function
            //     never changes.
            Intrinsic::FunctionPrototypeToString => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[],
                result: HelperResult::Value,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }),
            // NB: The helper gives what the special property cache of the
            //     shape of an object knows the builtin gives, which depends on
            //     the shapes and the @@toStringTag properties along its
            //     prototype chain, the strings for undefined and null, and for
            //     strings, numbers and booleans whose prototypes have no
            //     @@toStringTag along their chains, and declines for the rest.
            Intrinsic::ObjectPrototypeToString => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[],
                result: HelperResult::Lookup,
                reads: Locations::NAMED,
                writes: Locations::NONE,
            }),
            // NB: The helper looks up string keys in the VM's keyed property
            //     lookup cache, and declines where it misses and for values
            //     that are no data properties, whose getters are code. It
            //     reads the elements of indices, also of strings that are
            //     array indices, where indexed storage alone decides what a
            //     keyed get gives, and the length of arrays. A data property
            //     has its value whatever the receiver is.
            Intrinsic::ReflectGet => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value, HelperOperand::Value],
                result: HelperResult::Lookup,
                reads: Locations::NAMED.union(Locations::ELEMENTS_AND_COUNTS),
                writes: Locations::NONE,
            }),
            // NB: Whether an object is an error never changes, so the helper
            //     reads nothing and never declines.
            Intrinsic::ErrorIsError => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value],
                result: HelperResult::Lookup,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }),
            // NB: The helpers also decline for non-extensible objects whose own properties are not only those of
            //     their shape, like arrays with elements. They read the attributes of the properties of the shape,
            //     and whether the values of the properties are accessors.
            Intrinsic::ObjectIsFrozen | Intrinsic::ObjectIsSealed => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value],
                result: HelperResult::Lookup,
                reads: Locations::NAMED,
                writes: Locations::NONE,
            }),
            Intrinsic::NumberConstructor => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value],
                result: HelperResult::Value,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }),
            Intrinsic::NumberPrototypeToString => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[Int32 { absent: Some(10) }],
                result: HelperResult::Value,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }),
            // NB: The helpers decline for `this` values that are neither
            //     numbers nor Number objects, for digit counts that are
            //     neither numbers nor undefined, whose conversion may run
            //     code, and where the builtins throw.
            Intrinsic::NumberPrototypeToFixed
            | Intrinsic::NumberPrototypeToPrecision
            | Intrinsic::NumberPrototypeToExponential => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::OptionalValue],
                result: HelperResult::Value,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }),
            // NB: The helper declines where the target or the handler is no
            //     object, for which ProxyCreate throws.
            Intrinsic::NewProxy => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value, HelperOperand::Value],
                result: HelperResult::Value,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }),
            // NB: Called with a string pattern, RegExp makes the RegExp
            //     object `new RegExp` makes. The helpers decline for flags
            //     that are no string or undefined, for patterns and flags the
            //     constructor throws for, and for a constructor of another
            //     realm than the code: they run in the realm of the code,
            //     where RegExpAlloc would compare NewTarget with the wrong
            //     %RegExp% for the legacy features. The first RegExp object
            //     of a realm makes the shape of RegExp objects (see
            //     `ObjectCreate`).
            Intrinsic::RegExpConstructor | Intrinsic::NewRegExpObject => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[String, HelperOperand::OptionalValue],
                result: HelperResult::Value,
                reads: Locations::NONE,
                writes: Locations::SHAPES,
            }),
            // NB: The helper never declines.
            Intrinsic::NewStringObject => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[String],
                result: HelperResult::Value,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }),
            // NB: The helpers never decline. The first object of a kind with
            //     a prototype makes the shape of the prototype a prototype shape.
            Intrinsic::NewMap | Intrinsic::NewSet | Intrinsic::NewWeakMap | Intrinsic::NewWeakSet => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[],
                result: HelperResult::Value,
                reads: Locations::NONE,
                writes: Locations::SHAPES,
            }),
            // NB: The helper declines for this values that are no Date
            //     objects, which the builtin throws for, and for times that
            //     are no numbers, whose ToNumber may run code.
            Intrinsic::DatePrototypeSetTime => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value],
                result: HelperResult::Value,
                reads: Locations::NONE,
                writes: Locations::DATES,
            }),
            // NB: Parsing makes a number, without a cell, in the system time
            //     zone for strings without an offset. The helper declines for
            //     strings that do not parse, of which the builtin tells the
            //     host, which may run code.
            Intrinsic::DateParse => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[String],
                result: HelperResult::Lookup,
                reads: Locations::DATES,
                writes: Locations::NONE,
            }),
            // NB: The helper never declines.
            Intrinsic::NewDateObject => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value],
                result: HelperResult::Value,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }),
            // NB: Parsing makes a number, without a cell, and never declines.
            Intrinsic::ParseIntOfString => Some(HelperCall {
                receiver: String,
                arguments: &[Int32 { absent: Some(0) }],
                result: HelperResult::Lookup,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }),
            Intrinsic::ObjectIs => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value, HelperOperand::Value],
                result: HelperResult::Bool,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }),
            Intrinsic::StringPrototypeIndexOf => Some(call(&[String, START], HelperResult::Int32)),
            Intrinsic::StringPrototypeLastIndexOf => Some(call(&[String, END], HelperResult::Int32)),
            Intrinsic::StringPrototypeIncludes | Intrinsic::StringPrototypeStartsWith => {
                Some(call(&[String, START], HelperResult::Bool))
            }
            Intrinsic::StringPrototypeEndsWith => Some(call(&[String, END], HelperResult::Bool)),
            // NB: A length past the end of the string clamps to the rest of
            //     it, like the undefined length that an absent one is.
            Intrinsic::StringPrototypeSlice
            | Intrinsic::StringPrototypeSubstring
            | Intrinsic::StringPrototypeSubstr => Some(call(&[START, END], HelperResult::String)),
            Intrinsic::StringPrototypeToLowerCase
            | Intrinsic::StringPrototypeToUpperCase
            | Intrinsic::StringPrototypeTrim
            | Intrinsic::StringPrototypeTrimStart
            | Intrinsic::StringPrototypeTrimEnd => Some(call(&[], HelperResult::String)),
            // NB: The helpers decline for fill strings that are objects,
            //     whose conversion may run code, and for symbols and results
            //     too long for a string, which the builtins throw for.
            Intrinsic::StringPrototypePadStart | Intrinsic::StringPrototypePadEnd => Some(HelperCall {
                receiver: String,
                arguments: &[Int32 { absent: None }, HelperOperand::OptionalValue],
                result: HelperResult::Value,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }),
            // NB: The helper declines for descriptions that are no string or
            //     undefined, whose conversion may run code. Every call makes
            //     a new symbol.
            Intrinsic::SymbolConstructor => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::OptionalValue],
                result: HelperResult::Value,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }),
            // NB: The helper declines for `this` values that are no symbol,
            //     like Symbol objects, which the slow path unwraps.
            Intrinsic::SymbolPrototypeToString => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[],
                result: HelperResult::Value,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }),
            // NB: Without locales and options, the builtin compares with the
            //     default collator of the realm. The helper declines where
            //     the realm has not made it yet: making it runs the
            //     Intl.Collator constructor, which changes shapes.
            Intrinsic::StringPrototypeLocaleCompare => Some(call(&[String], HelperResult::Value)),
            // NB: Without locales, the builtins map the case for the default
            //     locale.
            Intrinsic::StringPrototypeToLocaleLowerCase | Intrinsic::StringPrototypeToLocaleUpperCase => {
                Some(call(&[], HelperResult::String))
            }
            // NB: The helpers take the steps of the builtins where they run
            //     no code (see the running_no_code() functions of
            //     StringPrototype): for string patterns, and RegExp objects
            //     whose symbol methods the builtins find and run without
            //     running code, which read and write their lastIndex. They
            //     decline otherwise, and where the builtins throw. Match and
            //     search make a RegExp object of a string pattern, and the
            //     first one of a realm makes the shape of RegExp objects (see
            //     `ObjectCreate`).
            Intrinsic::StringPrototypeMatch | Intrinsic::StringPrototypeSearch => Some(HelperCall {
                receiver: String,
                arguments: &[HelperOperand::Value],
                result: HelperResult::Value,
                reads: Locations::NAMED,
                writes: Locations::NAMED_SLOTS.union(Locations::SHAPES),
            }),
            Intrinsic::StringPrototypeReplace | Intrinsic::StringPrototypeReplaceAll => Some(HelperCall {
                receiver: String,
                arguments: &[HelperOperand::Value, HelperOperand::Primitive],
                result: HelperResult::Value,
                reads: Locations::NAMED,
                writes: Locations::NAMED_SLOTS,
            }),
            Intrinsic::StringPrototypeSplit => Some(HelperCall {
                receiver: String,
                arguments: &[HelperOperand::Value, HelperOperand::OptionalValue],
                result: HelperResult::Value,
                reads: Locations::NAMED,
                writes: Locations::NAMED_SLOTS,
            }),
            // NB: RegExpBuiltinExec reads and writes lastIndex.
            Intrinsic::RegExpPrototypeExec => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[String],
                result: HelperResult::Value,
                reads: Locations::NAMED,
                writes: Locations::NAMED_SLOTS,
            }),
            // NB: The helper asks whether the realm's RegExp intrinsics are
            //     unchanged. The first time a realm finds out, it makes
            //     the shape of %RegExp% a prototype shape to watch them.
            Intrinsic::RegExpPrototypeTest => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[String],
                result: HelperResult::Value,
                reads: Locations::NAMED,
                writes: Locations::NAMED_SLOTS.union(Locations::SHAPES),
            }),
            // NB: The helper declines for receivers that are no simple
            //     packed arrays, whose elements a slice may read through
            //     getters and proxies, and where the realm does not know
            //     yet that ArraySpeciesCreate makes a plain array, which the
            //     builtin finds out. Holey arrays, arrays with named
            //     properties like an own constructor and other objects take
            //     the slow path before the call. An end of i32::MAX is the
            //     length of every array it takes, as an absent end is.
            Intrinsic::ArrayPrototypeSlice => Some(HelperCall {
                receiver: HelperOperand::PackedArrayWithoutNamedProperties,
                arguments: &[START, Int32 { absent: Some(i32::MAX) }],
                result: HelperResult::Value,
                reads: Locations::NAMED.union(Locations::ELEMENTS_AND_COUNTS),
                writes: Locations::NONE,
            }),
            // NB: The helper asks whether @@species is unchanged. The first
            //     time a realm finds out, it makes the shape of %Array% a
            //     prototype shape to watch it.
            // NB: The helper asks whether @@species is unchanged, whose first
            //     watch writes shapes, like `ArrayPrototypeConcat`. It looks
            //     for an own `constructor` of the array.
            Intrinsic::ArraySpeciesCreate => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value, Int32 { absent: None }],
                result: HelperResult::Value,
                reads: Locations::NAMED,
                writes: Locations::SHAPES,
            }),
            Intrinsic::ArrayPrototypeConcat => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value],
                result: HelperResult::Value,
                reads: Locations::NAMED.union(Locations::ELEMENTS_AND_COUNTS),
                writes: Locations::SHAPES,
            }),
            // NB: The helpers decline for receivers that are neither empty arrays nor simple packed arrays, whose
            //     elements a search may read through getters and proxies.
            Intrinsic::ArrayPrototypeIncludes | Intrinsic::ArrayPrototypeIndexOf => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value, HelperOperand::Int32 { absent: Some(0) }],
                result: HelperResult::Value,
                reads: Locations::ELEMENTS_AND_COUNTS,
                writes: Locations::NONE,
            }),
            // NB: The helper declines for receivers that are neither empty nor simple packed arrays, for elements
            //     whose ToString may run code or throw, for separators that are neither undefined nor strings, and
            //     for results longer than a string can be.
            Intrinsic::ArrayPrototypeJoin => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::OptionalValue],
                result: HelperResult::Value,
                reads: Locations::ELEMENTS_AND_COUNTS,
                writes: Locations::NONE,
            }),
            // NB: The helper declines for receivers whose Sets of elements and length may be observable or throw.
            Intrinsic::ArrayPrototypeUnshift => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value],
                result: HelperResult::Value,
                reads: Locations::SHAPES.union(Locations::ELEMENTS_AND_COUNTS),
                writes: Locations::ELEMENTS_AND_COUNTS,
            }),
            // NB: The helper declines for values whose ToPrimitive may run code, and for those that NumberToBigInt
            //     or ToBigInt throw for or parse. Only calls use it: constructs of BigInt throw.
            Intrinsic::BigIntConstructor => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value],
                result: HelperResult::Value,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }),
            // NB: The helpers decline for negative numbers of bits, which ToIndex throws for, for values that are no
            //     BigInts, whose ToBigInt may run code, throw or parse, and for results larger than a BigInt can be.
            Intrinsic::BigIntAsIntN | Intrinsic::BigIntAsUintN => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Int32 { absent: None }, HelperOperand::Value],
                result: HelperResult::Value,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }),
            // NB: The helper declines for receivers that are no simple packed or empty arrays, whose Gets, Sets and
            //     Deletes of elements may be observable or throw. It reverses the elements in place.
            Intrinsic::ArrayPrototypeReverse => Some(HelperCall {
                receiver: HelperOperand::PackedElements,
                arguments: &[],
                result: HelperResult::Value,
                reads: Locations::ELEMENTS_AND_COUNTS,
                writes: Locations::ELEMENTS,
            }),
            Intrinsic::ArrayPrototypeShift => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[],
                result: HelperResult::Value,
                reads: Locations::ELEMENTS_AND_COUNTS.union(Locations::SHAPES),
                writes: Locations::ELEMENTS_AND_COUNTS,
            }),
            // NB: The helpers decline for receivers that are no collection of
            //     their kind, which the builtins throw for. They hash and
            //     compare keys without making cells. A collection of garbage
            //     drops only the entries of weak collections whose keys died,
            //     which no code can look up anymore, so a lookup stays right
            //     across allocations.
            Intrinsic::MapPrototypeGet
            | Intrinsic::MapPrototypeHas
            | Intrinsic::SetPrototypeHas
            | Intrinsic::WeakMapPrototypeGet
            | Intrinsic::WeakMapPrototypeHas
            | Intrinsic::WeakSetPrototypeHas => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value],
                result: HelperResult::Lookup,
                reads: Locations::COLLECTIONS,
                writes: Locations::NONE,
            }),
            // NB: The helpers decline for receivers that are no collection of
            //     their kind, which the getters throw for, and count the
            //     entries without making cells.
            Intrinsic::MapPrototypeSize | Intrinsic::SetPrototypeSize => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[],
                result: HelperResult::Lookup,
                reads: Locations::COLLECTIONS,
                writes: Locations::NONE,
            }),
            // NB: The helpers decline for receivers that are no view or
            //     buffer of their kind, which the getters throw for, and
            //     ArrayBuffer.prototype.byteLength also for shared buffers.
            //     The views of growable shared buffers, whose length
            //     another thread may change, take the slow path. Lengths
            //     and offsets of views and buffers change only in calls,
            //     which write everything, and the buffer of a DataView
            //     never changes.
            Intrinsic::TypedArrayPrototypeByteLength
            | Intrinsic::TypedArrayPrototypeByteOffset
            | Intrinsic::DataViewPrototypeByteLength
            | Intrinsic::DataViewPrototypeByteOffset
            | Intrinsic::ArrayBufferPrototypeByteLength => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[],
                result: HelperResult::Lookup,
                reads: Locations::TYPED_ARRAY_STORAGE,
                writes: Locations::NONE,
            }),
            // NB: The constructor is the receiver. Its helper constructs
            //     in the constructor's realm, and declines for negative
            //     lengths and lengths too long for a buffer, which the
            //     construct throws for. The first array of a kind makes
            //     the shape of the prototype of the kind a prototype shape.
            Intrinsic::NewTypedArray => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[Int32 { absent: Some(0) }],
                result: HelperResult::Value,
                reads: Locations::NONE,
                writes: Locations::SHAPES,
            }),
            // NB: The calls pass the byte index and the byte order (not
            //     zero for little-endian) as int32 values. The helpers
            //     decline for receivers that are no DataView, negative
            //     indices and accesses out of bounds, which the builtins
            //     throw for.
            Intrinsic::DataViewPrototypeGetFloat16
            | Intrinsic::DataViewPrototypeGetBigInt64
            | Intrinsic::DataViewPrototypeGetBigUint64 => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[Int32 { absent: Some(0) }, Int32 { absent: Some(0) }],
                result: HelperResult::Value,
                reads: Locations::ELEMENTS.union(Locations::TYPED_ARRAY_STORAGE),
                writes: Locations::NONE,
            }),
            // NB: Like the getters, and the setters also decline for
            //     values of other types than their elements, which the
            //     builtins convert.
            Intrinsic::DataViewPrototypeSetFloat16
            | Intrinsic::DataViewPrototypeSetBigInt64
            | Intrinsic::DataViewPrototypeSetBigUint64 => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[
                    Int32 { absent: Some(0) },
                    HelperOperand::Value,
                    Int32 { absent: Some(0) },
                ],
                result: HelperResult::Value,
                reads: Locations::TYPED_ARRAY_STORAGE,
                writes: Locations::ELEMENTS,
            }),
            // NB: The buffer of a view never changes. The helpers decline for
            //     receivers that are no view of their kind, which the getters
            //     throw for.
            Intrinsic::DataViewPrototypeBuffer | Intrinsic::TypedArrayPrototypeBuffer => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[],
                result: HelperResult::Lookup,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }),
            // NB: The helper never declines: the getter answers undefined
            //     for receivers that are no typed array. The name of the kind
            //     of a typed array never changes, but its string may be made
            //     on the first get.
            Intrinsic::TypedArrayPrototypeToStringTag => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[],
                result: HelperResult::Value,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }),
            // NB: The helper declines for receivers that are no
            //     SharedArrayBuffer, which the getter throws for, and for
            //     growable ones, whose length another thread may change.
            //     The length of a fixed-length one never changes.
            Intrinsic::SharedArrayBufferPrototypeByteLength => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[],
                result: HelperResult::Lookup,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }),
            // NB: The receiver is the ArrayBuffer constructor, which the
            //     builtin ignores. An absent argument is no view.
            Intrinsic::ArrayBufferIsView => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::OptionalValue],
                result: HelperResult::Bool,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }),
            // NB: The helpers decline for receivers that are no promise with
            //     the shape of new promises of the realm, where the realm does
            //     not know that SpeciesConstructor gives %Promise% (and for
            //     catch and finally, that %Promise.prototype%.then is the
            //     builtin), and for rejected promises nothing has handled, for
            //     which the builtin tells the host. The promises and the jobs
            //     they queue are in no location: only calls change them, and
            //     calls that allocate stay where they are and in their order.
            //     Absent arguments are undefined.
            Intrinsic::PromisePrototypeThen => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::OptionalValue, HelperOperand::OptionalValue],
                result: HelperResult::Value,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }),
            Intrinsic::PromisePrototypeCatch | Intrinsic::PromisePrototypeFinally => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::OptionalValue],
                result: HelperResult::Value,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }),
            // NB: The receiver is the constructor, for which the helper
            //     declines unless it is %Promise% of the realm. It declines
            //     for objects whose resolution may run code (see
            //     `try_promise_resolve()`).
            Intrinsic::PromiseResolve => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::OptionalValue],
                result: HelperResult::Value,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }),
            // NB: The helper declines for receivers that are no typed array,
            //     negative offsets, and sources whose steps would run code,
            //     clone a buffer or throw (see
            //     `set_typed_array_without_running_code()`). It reads the
            //     elements of an array source.
            Intrinsic::TypedArrayPrototypeSet => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value, Int32 { absent: Some(0) }],
                result: HelperResult::Value,
                reads: Locations::ELEMENTS_AND_COUNTS.union(Locations::TYPED_ARRAY_STORAGE),
                writes: Locations::ELEMENTS,
            }),
            // NB: The end is undefined or an int32. The helper declines for
            //     receivers that are no typed array or are out of bounds,
            //     values of another type than the elements, which the builtin
            //     converts, and ends of other types.
            Intrinsic::TypedArrayPrototypeFill => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[
                    HelperOperand::Value,
                    Int32 { absent: Some(0) },
                    HelperOperand::OptionalValue,
                ],
                result: HelperResult::Value,
                reads: Locations::TYPED_ARRAY_STORAGE,
                writes: Locations::ELEMENTS,
            }),
            // NB: The end is undefined or an int32. The helper declines for
            //     receivers that are no typed array or are out of bounds, and
            //     where SpeciesConstructor would not find the default
            //     constructor without running code (see
            //     `subarray_without_running_code()`): it reads named
            //     properties of the receiver, its prototype and constructors.
            //     Creating the view may create a shape.
            Intrinsic::TypedArrayPrototypeSubarray => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[Int32 { absent: Some(0) }, HelperOperand::OptionalValue],
                result: HelperResult::Value,
                reads: Locations::NAMED.union(Locations::TYPED_ARRAY_STORAGE),
                writes: Locations::SHAPES,
            }),
            // NB: The constructor is the receiver. Its helper constructs in
            //     the constructor's realm, and declines for negative lengths,
            //     lengths too long for a buffer and buffers it cannot
            //     allocate, which the construct throws for. Creating the
            //     buffer may create a shape.
            Intrinsic::NewArrayBuffer | Intrinsic::NewSharedArrayBuffer => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[Int32 { absent: Some(0) }],
                result: HelperResult::Value,
                reads: Locations::NONE,
                writes: Locations::SHAPES,
            }),
            // NB: Like the lookups, these decline for receivers of other
            //     kinds, and the setters of weak collections also for keys
            //     that cannot be held weakly, which the builtins throw for.
            Intrinsic::MapPrototypeDelete
            | Intrinsic::SetPrototypeAdd
            | Intrinsic::SetPrototypeDelete
            | Intrinsic::WeakSetPrototypeAdd => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value],
                result: HelperResult::Value,
                reads: Locations::COLLECTIONS,
                writes: Locations::COLLECTIONS,
            }),
            // NB: The helpers decline for receivers that are no iterator of
            //     their kind. Map and Set iterators read the entries of
            //     their collection.
            Intrinsic::MapIteratorPrototypeNext
            | Intrinsic::SetIteratorPrototypeNext
            | Intrinsic::StringIteratorPrototypeNext => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[],
                result: HelperResult::Value,
                reads: Locations::ITERATORS.union(Locations::COLLECTIONS),
                writes: Locations::ITERATORS,
            }),
            // NB: The helper declines for receivers that are no RegExp String
            //     iterator, and where RegExpExec would run code (see
            //     `RegExpStringIteratorPrototype::step()`). It reads and
            //     writes the lastIndex of the RegExp object of the iterator.
            Intrinsic::RegExpStringIteratorPrototypeNext => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[],
                result: HelperResult::Value,
                reads: Locations::ITERATORS.union(Locations::NAMED),
                writes: Locations::ITERATORS.union(Locations::NAMED_SLOTS),
            }),
            // NB: The helpers decline for receivers that are no iterator of
            //     their kind, and at the end of the iteration, which the
            //     step makes done, for the slow path to finish it.
            Intrinsic::MapIteratorStep | Intrinsic::SetIteratorStep | Intrinsic::StringIteratorStep => {
                Some(HelperCall {
                    receiver: HelperOperand::Value,
                    arguments: &[],
                    result: HelperResult::Value,
                    reads: Locations::ITERATORS.union(Locations::COLLECTIONS),
                    writes: Locations::ITERATORS,
                })
            }
            // NB: The helper declines where %String.prototype%[@@iterator]
            //     or the next method of String iterators is another
            //     function, which the runtime watches.
            Intrinsic::GetStringIterator => Some(HelperCall {
                receiver: String,
                arguments: &[],
                result: HelperResult::Value,
                reads: Locations::NAMED,
                writes: Locations::NONE,
            }),
            // NB: The helpers decline for receivers the builtins throw for,
            //     and the array iterators also for primitives, which they
            //     convert to objects. The first iterator of a kind makes the
            //     shape of such iterators (see `ObjectCreate`).
            Intrinsic::MapPrototypeEntries
            | Intrinsic::MapPrototypeKeys
            | Intrinsic::MapPrototypeValues
            | Intrinsic::SetPrototypeValues
            | Intrinsic::SetPrototypeEntries
            | Intrinsic::ArrayPrototypeEntries
            | Intrinsic::ArrayPrototypeKeys
            | Intrinsic::ArrayPrototypeValues => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[],
                result: HelperResult::Value,
                reads: Locations::SHAPES,
                writes: Locations::SHAPES,
            }),
            // NB: Typed arrays that are out of bounds, like those of detached
            //     buffers, are left to the builtins, which throw for them.
            Intrinsic::TypedArrayPrototypeEntries
            | Intrinsic::TypedArrayPrototypeKeys
            | Intrinsic::TypedArrayPrototypeValues => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[],
                result: HelperResult::Value,
                reads: Locations::SHAPES.union(Locations::TYPED_ARRAY_STORAGE),
                writes: Locations::SHAPES,
            }),
            // NB: The helpers decline for other values, and where the
            //     iteration methods of their kind are other functions, which
            //     the runtime watches. Iterating a Map or Set makes a new
            //     iterator (see `MapPrototypeEntries`).
            Intrinsic::GetMapIterator | Intrinsic::GetSetIterator => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[],
                result: HelperResult::Value,
                reads: Locations::NAMED,
                writes: Locations::SHAPES,
            }),
            Intrinsic::GetArrayIterator => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[],
                result: HelperResult::Value,
                reads: Locations::NAMED,
                writes: Locations::NONE,
            }),
            // NB: The helpers take the steps of the builtins where they run
            //     no code, on RegExp objects that have the shape they were
            //     made with and lastIndex values that are numbers, while the
            //     properties of RegExp.prototype the steps read are the
            //     builtins of the realm, and decline otherwise, also for
            //     replacements with substitutions, limits that are no number
            //     or undefined, and where the builtins throw. They read and
            //     write lastIndex.
            Intrinsic::RegExpPrototypeSymbolMatch | Intrinsic::RegExpPrototypeSymbolSearch => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[String],
                result: HelperResult::Value,
                reads: Locations::NAMED,
                writes: Locations::NAMED_SLOTS,
            }),
            Intrinsic::RegExpPrototypeSymbolReplace => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[String, String],
                result: HelperResult::Value,
                reads: Locations::NAMED,
                writes: Locations::NAMED_SLOTS,
            }),
            Intrinsic::RegExpPrototypeSymbolSplit => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[String, HelperOperand::OptionalValue],
                result: HelperResult::Value,
                reads: Locations::NAMED,
                writes: Locations::NAMED_SLOTS,
            }),
            // NB: The helpers take the steps of the builtins where they run
            //     no code (see `symbol_match_all_running_no_code()` and
            //     `match_all_running_no_code()` of the runtime), and decline
            //     otherwise, and where the builtins throw. They make a RegExp
            //     object and a RegExp String iterator, and the first of
            //     either in a realm makes the shape of objects with its
            //     prototype (see `ObjectCreate`).
            Intrinsic::RegExpPrototypeSymbolMatchAll => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[String],
                result: HelperResult::Value,
                reads: Locations::NAMED,
                writes: Locations::NAMED_SLOTS.union(Locations::SHAPES),
            }),
            Intrinsic::StringPrototypeMatchAll => Some(HelperCall {
                receiver: String,
                arguments: &[HelperOperand::Value],
                result: HelperResult::Value,
                reads: Locations::NAMED,
                writes: Locations::NAMED_SLOTS.union(Locations::SHAPES),
            }),
            // NB: The helpers decline for receivers that are no Temporal
            //     object of their kind, which the getters throw for. The
            //     fields of Temporal objects never change, so the helpers
            //     read nothing that can change.
            Intrinsic::TemporalGetter(_) => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[],
                result: HelperResult::Lookup,
                reads: Locations::NONE,
                writes: Locations::NONE,
            }),
            // NB: The helper declines for receivers that are no RegExp object,
            //     which the getter throws for, or returns undefined for if
            //     they are %RegExp.prototype%. Only RegExp.prototype.compile,
            //     a native function, changes the flags of a RegExp object,
            //     and the lastIndex property, a named slot, with them.
            Intrinsic::RegExpPrototypeFlag(_) => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[],
                result: HelperResult::Lookup,
                reads: Locations::NAMED_SLOTS,
                writes: Locations::NONE,
            }),
            Intrinsic::MapPrototypeSet | Intrinsic::WeakMapPrototypeSet => Some(HelperCall {
                receiver: HelperOperand::Value,
                arguments: &[HelperOperand::Value, HelperOperand::Value],
                result: HelperResult::Value,
                reads: Locations::COLLECTIONS,
                writes: Locations::COLLECTIONS,
            }),
            _ => None,
        }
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
    /// How JIT code allocates arrays itself; see `ArrayAllocationInfo`.
    pub array_allocation: ArrayAllocationInfo,
    /// How JIT code allocates closures itself; see `FunctionAllocationInfo`.
    pub function_allocation: FunctionAllocationInfo,
    /// `Environment* libjs_jit_create_lexical_environment(VM*, Environment* parent, Executable*, u32 layout)`: what `CreateLexicalEnvironment` (without a catch
    /// environment) creates, for JIT code that cannot allocate it itself
    /// (see `LexicalEnvironmentTemplateSnapshot`), or 0.
    pub create_lexical_environment: u64,
    /// `u64 asm_helper_to_boolean(u64 encoded_value)`, returning 0 or 1.
    pub to_boolean: u64,
    /// `u64 asm_helper_strictly_equals(u64 encoded_lhs, u64 encoded_rhs)`, returning 0 or 1.
    pub strictly_equals: u64,
    /// `u64 libjs_jit_primitive_to_string(VM*, u64 primitive)`:
    /// `String(primitive)`.
    pub primitive_to_string: u64,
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
    /// `void libjs_jit_remember_vm_cache_get(VM*, u64 base, PropertyLookupCache*,
    /// u64 name)`: copies the entry of the VM's keyed property lookup cache
    /// that a megamorphic named get of `base` found after missing
    /// the tables of its cache into those tables, or 0.
    pub remember_vm_cache_get: u64,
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
    /// `i64 libjs_jit_call_forwarding_arguments(VM*, ExecutionContext* frame, u32 pc)`:
    /// runs the `Call` instruction at `pc` of `frame`, `f.apply(this_arg, arguments)`
    /// whose callee is `Function.prototype.apply` and whose last argument is
    /// the frame's arguments object, which the compiled code never created:
    /// calls `f` with `this_arg` and the frame's passed arguments, and
    /// returns a slow path control word like `jit_call`.
    pub call_forwarding_arguments: u64,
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
    /// `i64 libjs_jit_finish_direct_construct(VM*, ExecutionContext* frame,
    /// u32 pc, u64 status, u64 value)`: like `finish_direct_call` for a
    /// construct whose frame did not return to the construct stub, with the
    /// value from `prepare_construct`.
    pub finish_direct_construct: u64,
    /// The address of the construct stub (see
    /// `codegen::generate_construct_stub()`), or 0 if JIT code makes
    /// constructs through `jit_call`.
    pub construct_stub: u64,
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
    /// `i64 libjs_jit_finish_inlined_direct_call(VM*, ExecutionContext*
    /// frame, u32 site, u64 frame_pointer, u64 status)`: like
    /// `finish_direct_call` for a direct call at an inlined call `site`,
    /// once it materialized the frames of its inlined calls below the
    /// callee's frame.
    pub finish_inlined_direct_call: u64,
    /// `i64 libjs_jit_inlined_raw_native_exception(VM*, ExecutionContext*
    /// frame, u32 site, u64 frame_pointer, u64 exception)`: like
    /// `raw_native_exception` for a native call at an inlined call `site`,
    /// once it materialized the frames of its inlined calls below the
    /// native function's frame.
    pub inlined_raw_native_exception: u64,
    /// `u64 libjs_jit_array_push(Array*, u64 value)`: appends `value` to the
    /// array, which `Array.prototype.push` would append it to without any
    /// observable step, growing its packed elements, and returns the new
    /// length as a value.
    pub array_push: u64,
    /// `u64 (VM*, u64 receiver, i32 start, i32 delete_count, Value* items,
    /// u32 item_count)`: splices a plain packed array without running code,
    /// or returns the empty value without observable effects.
    pub array_splice: u64,
    /// `void libjs_jit_store_holey_element(Object*, u32 index, u64 value)`:
    /// stores `value` at `index`, below the length of the holey elements of
    /// an array whose prototype chain has no indexed properties, growing the
    /// elements where they have no room for it (or making them a dictionary,
    /// where the store is sparse), and makes them packed if it filled their
    /// last hole.
    pub store_holey_element: u64,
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
    /// The watchpoint set of the realm of the compiled code that stays valid
    /// while strings are iterated with its builtin iterators, if they were
    /// (see `strings_are_iterated_with_builtin_iterators()` in the
    /// runtime), and only if a `GetIterator` instruction of the snapshot got
    /// String iterators. Code that depends on it must list it in
    /// `CompiledCode::embedded_cells`.
    pub string_iteration_watchpoint_set: Option<CellId>,
    /// Likewise while Maps, Sets and their iterators are iterated with its
    /// builtin iterators, and array iterators as themselves (see
    /// `maps_are_iterated_with_builtin_iterators()` and the like in the
    /// runtime), each only if a `GetIterator` instruction of the snapshot
    /// got iterators of that kind.
    pub map_iteration_watchpoint_set: Option<CellId>,
    pub set_iteration_watchpoint_set: Option<CellId>,
    pub array_iterator_iteration_watchpoint_set: Option<CellId>,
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
/// 5. Store `allocated + cell_size` to `heap + heap_allocated_bytes_offset`,
///    and add `cell_size` to the u64 at
///    `heap + heap_total_allocated_bytes_offset`.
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
    pub heap_total_allocated_bytes_offset: u32,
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
/// `count` packed `undefined` elements.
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
    /// `VmHead::execution_generation` (u32).
    pub vm_execution_generation: u32,
}

/// How much one compile job inlines, in bytecode instructions of the callees.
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
    exit_sites: (u32, ExitKind),
    builtin_exit_sites: (CellId, u32, ExitKind),
    property_caches: PropertyCacheSnapshot,
    property_cache_entries: PropertyCacheEntrySnapshot,
    call_feedback: CallFeedbackSnapshot,
    keyed_feedback: KeyedFeedbackSnapshot,
    captured_bindings: (EnvironmentCoordinate, GlobalValueSnapshot),
    imports: ImportSnapshot,
    namespace_exports: NamespaceExportSnapshot,
    object_shape_caches: Option<ShapeSnapshot>,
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
    pub indexed_storage_kind_none: u8,
    pub indexed_storage_kind_packed: u8,
    pub indexed_storage_kind_holey: u8,
    /// `value_storage::MAX_CELL_CAPACITY`: packed and holey indexed storage
    /// with a larger capacity gives memory back where a truncation leaves a
    /// third of it or less in use (see `Object::truncate_indexed_elements()`
    /// in the runtime).
    pub indexed_elements_max_cell_capacity: u32,
    /// `Object::Flag::IsExtensible`.
    pub object_flag_is_extensible: u16,
    /// `Object::Flag::HasMagicalLengthProperty`, which only arrays have.
    pub object_flag_has_magical_length: u16,
    /// The classes (pointers) of plain objects, of `StringObject`s and of
    /// `%String.prototype%`.
    pub object_class: u64,
    pub string_object_class: u64,
    pub string_prototype_class: u64,
    /// `Object::Flag::MayInterfereWithIndexedPropertyAccess`.
    pub object_flag_may_interfere: u16,
    /// Where an array keeps its flags (u8), and the bits of them that say that its length is not writable and that it
    /// is the target of a proxy.
    pub array_flags: u32,
    pub array_flag_length_not_writable: u8,
    pub array_flag_is_proxy_target: u8,
    /// `Shape::prototype`.
    pub shape_prototype: u32,
    /// `Object::Flag::IsTypedArray`.
    pub object_flag_is_typed_array: u16,
    /// `Object::Flag::IsHTMLDDA`.
    pub object_flag_is_htmldda: u16,
    /// `Object::Flag::IsPlatformObject` and `Object::Flag::IsGlobalObject`.
    pub object_flag_is_platform_object: u16,
    pub host_object_host_class: u32,
    pub host_class_parent: u32,
    pub object_flag_is_global_object: u16,
    /// `Object::Flag::RequiresSlowAddOwnProperty`.
    pub object_flag_requires_slow_add_own_property: u16,
    /// The capacity (u32) of heap named property storage, relative to the
    /// pointer to its first property.
    pub named_properties_capacity: i32,
    /// `Shape::property_count` (u32).
    pub shape_property_count: u32,
    /// `TypedArrayBase::cached_data_offset` (u64): the offset of the
    /// element data in the primitive storage cage, or
    /// `typed_array_cached_data_offset_invalid`.
    pub typed_array_cached_data_offset: u32,
    pub typed_array_cached_data_offset_invalid: u64,
    /// `TypedArrayBase::array_length.length` (u64).
    pub typed_array_array_length: u32,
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
    /// `PrimitiveString::length_in_utf16_code_units` (u32).
    pub primitive_string_length: u32,
    /// `PrimitiveString::utf16_string`: the word of the string's storage,
    /// once it has one, which is the identity of a fly string.
    pub primitive_string_storage: u32,
    /// The byte of `PrimitiveString` that holds its interned flag, and the flag's bit
    /// in it: a string is interned if `byte & primitive_string_interned_mask` is not 0.
    pub primitive_string_is_interned: u32,
    pub primitive_string_interned_mask: u8,
    /// The bits of the same byte that hold the kind of a deferred string
    /// (a rope, a substring or an inline string), which has no storage yet:
    /// 0 once resolved.
    pub primitive_string_deferred_kind_mask: u8,
    /// The deferred kind of inline strings, which keep their ASCII bytes in
    /// the cell, at `primitive_string_inline_storage`.
    pub primitive_string_deferred_kind_inline: u8,
    pub primitive_string_inline_storage: u32,
    /// Short `Utf16String`s keep their ASCII bytes in the storage word: its
    /// lowest byte holds `utf16_short_string_flag` and the byte count,
    /// shifted left by `utf16_short_string_byte_count_shift`, and the bytes
    /// follow. Other storage words point at a `Utf16StringData`.
    pub utf16_short_string_flag: u8,
    pub utf16_short_string_byte_count_shift: u8,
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
    /// The address of the VM's array of the strings of the 128 ASCII
    /// characters (cell pointers), or 0 for code without one.
    pub single_ascii_character_strings: u64,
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
    /// The class (pointer) of `ArrayIterator`s, which starts their cells.
    pub array_iterator_class: u64,
    /// `ArrayIterator::array` (value): `[[IteratedArrayLike]]`.
    pub array_iterator_array: u32,
    /// `ArrayIterator::index` (u64): `[[ArrayLikeNextIndex]]`.
    pub array_iterator_index: u32,
    /// `ArrayIterator::iteration_kind` (u8): `[[ArrayLikeIterationKind]]`.
    pub array_iterator_kind: u32,
    /// The `[[ArrayLikeIterationKind]]` of iterators over values.
    pub array_iterator_kind_value: u8,
    /// The class (pointer) of `ProxyObject`s, which has no subclasses.
    pub proxy_object_class: u64,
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
    /// `PropertyLookupCache::Entry::shape_dictionary_generation` (u32).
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
    /// `ObjectMethods::is_cacheable_for_property_absence`, a bool that is
    /// true for classes whose objects have no other properties than those of
    /// their shape, or 0 if JIT code does not check it.
    pub object_methods_is_cacheable_for_property_absence: u32,
    /// The entries of the VM's keyed property lookup cache, which remembers
    /// lookups of names on shapes for keyed accesses whose own caches do not
    /// have them, or 0 if JIT code does not look in it. The primary slot
    /// uses the top `keyed_lookup_cache_index_bits` bits of the product of
    /// the hash multiplier and the shape address XORed with both halves of
    /// the fly string identity. Each pair is aligned to twice the entry size,
    /// so XORing the slot address with the entry size selects the other slot.
    pub keyed_lookup_cache_entries: u64,
    /// The entries of the VM's keyed property store cache, laid out and
    /// found like those of its keyed property lookup cache, whose
    /// `ChangeOwnProperty` entries remember the writable own data properties
    /// that string-keyed stores change, or 0 if JIT code does not look in it.
    pub keyed_store_cache_entries: u64,
    pub keyed_lookup_cache_index_bits: u32,
    /// The size of an entry, a power of two.
    pub keyed_lookup_cache_entry_size: u32,
    /// The offsets in an entry of its type (u32, a
    /// `PropertyLookupCache::Entry::Type`), property offset (u32), dictionary
    /// generation (u32), shape (cell pointer) and name identity (word).
    pub keyed_lookup_cache_entry_type: u32,
    pub keyed_lookup_cache_property_offset: u32,
    pub keyed_lookup_cache_dictionary_generation: u32,
    pub keyed_lookup_cache_shape: u32,
    pub keyed_lookup_cache_name: u32,
    /// The offset in an entry of the object (a cell pointer) that holds the
    /// property of a `GetPropertyInPrototypeChain` entry, or 0 if JIT code
    /// does not use such entries.
    pub keyed_lookup_cache_prototype: u32,
    /// The offset in an entry of the prototype chain validity (a cell
    /// pointer, or null for shapes without a prototype) that a
    /// `GetMissingProperty` entry relies on, or 0 if JIT code does not use
    /// such entries.
    pub keyed_lookup_cache_prototype_chain_validity: u32,
    /// The offset in an entry of the store cache of the shape (a cell
    /// pointer) that an `AddOwnProperty` entry gives the objects it adds
    /// the property to, or 0 if JIT code does not use such entries.
    pub keyed_lookup_cache_new_shape: u32,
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
    /// The tag of `PropertyLookupCache::data` for `MegamorphicData`.
    pub property_lookup_cache_megamorphic_tag: u64,
    /// `PropertyLookupCache::MegamorphicData::primary_entries` (entries).
    pub property_lookup_cache_megamorphic_primary_entries: u32,
    /// `PropertyLookupCache::MegamorphicData::secondary_entries` (entries).
    pub property_lookup_cache_megamorphic_secondary_entries: u32,
    /// `PropertyLookupCache::MegamorphicData::vm_cache_lessons` (u32): how
    /// many entries compiled code copied into the tables from the VM's keyed
    /// property lookup cache.
    pub property_lookup_cache_megamorphic_vm_cache_lessons: u32,
    /// `MAX_MEGAMORPHIC_VM_CACHE_LESSONS`: how many such entries a cache
    /// takes.
    pub property_lookup_cache_megamorphic_max_vm_cache_lessons: u32,
    /// `PropertyLookupCache::megamorphic_index_bits`: the size of both
    /// megamorphic tables is two to this power.
    pub property_lookup_cache_megamorphic_index_bits: u32,
    /// `PropertyLookupCache::megamorphic_hash_multiplier`: the hash of an
    /// entry is the low 32 bits of `shape ^ key` times this (in 32 bits),
    /// its primary index the top `index_bits` bits of that and its
    /// secondary index the next ones.
    pub property_lookup_cache_megamorphic_hash_multiplier: u32,
    /// `u64 asm_try_get_by_id_cache(u64 base, PropertyLookupCache*)`: the value of the
    /// property from any entry of the cache, or the empty value.
    pub try_get_by_id_cache: u64,
    /// `i64 asm_try_put_by_id_cache(VM*, u32 pc, Op::PutById const*, Op::PutById::Values&)`:
    /// stores through any entry of the running executable's cache, returning 0 if it did.
    pub try_put_by_id_cache: u64,
}
