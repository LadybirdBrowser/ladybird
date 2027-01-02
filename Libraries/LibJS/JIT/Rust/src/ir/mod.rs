/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The JIT's SSA intermediate representation.
//!
//! A `Graph` is a list of blocks in linear order. Every block has phis, a
//! body of nodes, and exactly one control node that ends it. All nodes live in
//! one arena and are named by `NodeId`. Constants are graph level nodes that
//! belong to no block: they are rematerialized wherever they are used.
//!
//! Frame memory (the interpreter's `ExecutionContext` slots) is not SSA: the
//! graph builder tracks which SSA value each frame slot holds and moves values
//! between frame memory and SSA values with `LoadSlot` and `StoreSlot`.

mod dump;
mod info;
pub mod value;

pub use info::Inputs;
pub use info::NodeProperties;
pub use info::OpInfo;
pub use libjs_abi::locations::Locations;

pub use dump::dump;
pub use dump::node_text;
pub use libjs_abi::Builtin;
pub use libjs_abi::PropertyKind;
pub use libjs_abi::SuspendKind;

use ak::Zone;
use ak::ZoneMap;
use ak::ZoneVec;

use crate::bytecode::OpCode;
use crate::code::ExitKind;
use crate::code::Repr;
use crate::code::ResumeMode;
use crate::snapshot::CellId;
use crate::snapshot::DirectGetter;
use crate::snapshot::Intrinsic;

/// What a generic `Call` (an `Op::Generic` or `Op::CallSlowPath` node) may
/// assume of its callee, as the graph builder read it from the call's
/// feedback and prepared for it. The code generator knows the callee only
/// from this, never from the feedback: an inlined builtin's call of its
/// callback has the feedback of the builtin's call site, not its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GenericCall {
    /// The single native function that the call makes (or the construct
    /// constructs) in a native frame, with `Function.prototype.call` where
    /// every call went through it (see
    /// `CallFeedbackSnapshot::native_call_of_generic_call()`). The code embeds
    /// their cells and has room for the frame.
    pub native: Option<(crate::snapshot::NativeCallTarget, Option<CellId>)>,
    /// The single callee, if it is a builtin that forwards the call, which
    /// the code makes itself. The code embeds the function.
    pub intrinsic: Option<(CellId, Intrinsic)>,
}
use crate::snapshot::NativeCallTarget;
use crate::snapshot::SampleSlot;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct NodeId(pub u32);

/// The slot `Graph::frame_state_values()` lists the properties of virtual
/// objects with, which are in no frame slot.
pub const VIRTUAL_OBJECT_PROPERTY: u32 = u32::MAX;

/// The slot frame states list the function object of a frame of an inlined
/// closure with (see `code::CALLEE_SLOT`).
pub use crate::code::CALLEE_SLOT;

impl NodeId {
    pub fn from_index(index: usize) -> Self {
        Self(u32::try_from(index).expect("node count fits in u32"))
    }

    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockId(pub u32);

impl BlockId {
    pub fn from_index(index: usize) -> Self {
        Self(u32::try_from(index).expect("block count fits in u32"))
    }

    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FrameStateId(pub u32);

impl FrameStateId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// A field of an execution context that fast paths read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameField {
    LexicalEnvironment,
    PrivateEnvironment,
    Realm,
    Executable,
    Function,
}

impl FrameField {
    pub const ALL: [FrameField; 5] = [
        FrameField::LexicalEnvironment,
        FrameField::PrivateEnvironment,
        FrameField::Realm,
        FrameField::Executable,
        FrameField::Function,
    ];

    /// Whether instructions of the frame's function can change the field:
    /// the environments change, the realm and the executable do not.
    pub fn is_environment(self) -> bool {
        matches!(self, FrameField::LexicalEnvironment | FrameField::PrivateEnvironment)
    }
}

/// What `Op::Branch` tests its inputs for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchCondition {
    /// Is the tagged input truthy?
    Truthy,
    /// The input is a `Repr::Bool`.
    Bool,
    /// The input is a tagged value: is it `undefined` or `null`?
    Nullish,
    /// The input is a tagged value: is it `undefined`?
    Undefined,
    /// The input is a tagged value: is it an object?
    Object,
    /// The input is a tagged value: is it an int32 that is not negative?
    NonNegativeInt32,
    /// Input 0 is a tagged value and input 1 its `CellAddress`: is it an
    /// object whose elements are of this kind, like `Op::CheckElements`
    /// checks?
    ElementsKind(ElementsKind),
    /// The `Repr::Int32` input 0, as an unsigned number, is below the
    /// `Repr::Int32` input 1: is it an index within that count, like
    /// `Op::CheckBounds` checks?
    IndexInBounds,
    /// Like `IndexInBounds`, with two counts, the `Repr::Int32` inputs 1 and
    /// 2: is the index within both?
    IndexInBothBounds,
    /// The input is the `Repr::Pointer` of an object: does it have a
    /// magical length, like an array?
    MagicalLength,
    /// Is the object at the input pointer a plain object whose keys
    /// are all in its shape, with no indexed or unimplemented properties?
    /// If given, its shape must be the one specified as well.
    PlainNamedObject(Option<CellId>),
    /// The input is the `Repr::Pointer` of an object: is it extensible?
    Extensible,
    /// The input is the `Repr::Pointer` of an object: is its
    /// [[IsExtensible]] the ordinary one, which returns whether it is
    /// extensible, and runs no code?
    OrdinaryIsExtensible,
    /// The input is the `Repr::Pointer` of an object: does it have the
    /// `[[IsHTMLDDA]]` internal slot (`document.all`)?
    HtmlDdaObject,
    /// The input is the `Repr::Pointer` of an object: is it an array that a
    /// `[[Set]]` of an element it does not have defines that element on
    /// without running any code, because it is extensible, does not
    /// interfere with indexed access, is no proxy target, and its prototype
    /// is the realm's `%Array.prototype%` (like `Op::CheckAppendableArray`
    /// checks, whatever its length and storage)? The code depends on arrays
    /// inheriting no elements from there.
    HoleFillableArray,
    /// The input is the `Repr::Pointer` of an object: is it an array
    /// iterator of the given kind?
    ArrayIterator(PropertyKind),
    /// The input is the `Repr::Pointer` of an object: is it a Proxy exotic
    /// object?
    ProxyObject,
    /// The input is a tagged value: is it a Date object, like `Op::CheckDate`
    /// checks?
    Date,
    /// The input is the `Repr::Pointer` of an object: is it a DataView?
    DataView,
    /// The input is the `Repr::Pointer` of an object: is it a typed array, of
    /// any kind, like `Op::CheckTypedArray` checks?
    TypedArray,
    /// The input is the pointer to an object with ordinary elements.
    /// Does it have a null prototype, or the realm's default prototype
    /// chain with no indexed properties, so missing indices read undefined?
    NoInheritedElements,
    /// The input is the `Repr::Pointer` of an object: is it an array whose
    /// shape has the realm's `%Array.prototype%` as its prototype and no
    /// named properties, so that it has no own `@@iterator`?
    ArrayWithRealmArrayPrototypeAndNoNamedProperties,
    /// The input is the `Repr::Pointer` address of a cell that holds an
    /// optional watchpoint set: does it hold one that is still valid?
    HoldsValidWatchpointSet,
    /// Input 0 is an object and input 1 its address: does it have the
    /// shape, like `Op::ShapeSwitch` cases test it? Only the refinements of
    /// those cases have this condition; no branch does.
    Shape(ShapeCheck),
    /// The two `Repr::Int32` inputs compare like `Op::Int32Compare`.
    Int32(Comparison),
    /// Is the bitwise AND of the two int32 inputs zero (or nonzero)?
    Int32Test { zero: bool },
    /// The two `Repr::Float64` inputs compare like `Op::Float64Compare`.
    Float64(Comparison),
    /// The two tagged inputs compare like `Op::TaggedEquals`.
    TaggedEquals { equal: bool },
    /// The input is a tagged value: is it an int32?
    Int32Value,
    /// The input is a tagged value: is it an int32 or a boolean, whose low
    /// 32 bits are its ToInt32 either way?
    Int32OrBoolean,
    /// Is the tagged input an int32, a boolean, null or undefined?
    /// Their low 32 bits give their ToInt32.
    Int32Payload,
    /// The input is a tagged value: is it a double, a number that is no
    /// int32?
    Double,
    /// The input is a tagged value: is it a string?
    String,
    /// The inputs are tagged values: is either a boolean, undefined, null,
    /// an object or a symbol, so that they are strictly equal exactly when
    /// their bits are?
    IdentityComparable,
    /// The input is a tagged value: is it the function object of the builtin
    /// function, of any realm?
    Builtin(Builtin),
    /// Input 0 is the address of an object, input 1 that of the property iterator cache of a for-in
    /// loop over it (`ObjectPropertyIteratorCacheData`): are the keys the
    /// cache holds still those of the object, because it has the shape (and
    /// packed indexed properties) the cache was made for and its prototype
    /// chain is unchanged?
    PropertyIteratorCacheValid,
    /// The input is a tagged value: is it an accessor, whose getter is the
    /// function `getter` if there is one?
    Accessor { getter: Option<CellId> },
}

/// Which properties `ProbeHasProperty` accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropertyTest {
    /// An own or inherited property, like `in`.
    Any,
    /// An own property, like `Object.hasOwn`.
    Own,
    /// An enumerable own property, like `Object.prototype.propertyIsEnumerable`.
    Enumerable,
}

/// What `typeof` results in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeofKind {
    Number,
    Undefined,
    Object,
    String,
    Symbol,
    Boolean,
    Bigint,
    Function,
}

/// Which function of an accessor property an access calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessorPart {
    Getter,
    Setter,
}

/// A shape an object may have, as `CheckShape` and `ShapeSwitch` test it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ShapeCheck {
    pub shape: CellId,
    /// For dictionary shapes, the generation the shape must still have.
    pub dictionary_generation: Option<u32>,
}

/// The type of the elements of a typed array.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TypedArrayElement {
    Uint8,
    Uint8Clamped,
    Int8,
    Uint16,
    Int16,
    Int32,
    Uint32,
    Float32,
    Float64,
}

impl TypedArrayElement {
    pub const ALL: [TypedArrayElement; 9] = [
        TypedArrayElement::Uint8,
        TypedArrayElement::Uint8Clamped,
        TypedArrayElement::Int8,
        TypedArrayElement::Uint16,
        TypedArrayElement::Int16,
        TypedArrayElement::Int32,
        TypedArrayElement::Uint32,
        TypedArrayElement::Float32,
        TypedArrayElement::Float64,
    ];

    /// How many bytes an element takes.
    pub fn size(self) -> u8 {
        match self {
            TypedArrayElement::Uint8 | TypedArrayElement::Uint8Clamped | TypedArrayElement::Int8 => 1,
            TypedArrayElement::Uint16 | TypedArrayElement::Int16 => 2,
            TypedArrayElement::Int32 | TypedArrayElement::Uint32 | TypedArrayElement::Float32 => 4,
            TypedArrayElement::Float64 => 8,
        }
    }

    /// Whether the elements are floats, which loads and stores of typed
    /// arrays and DataViews take as a `Repr::Float64`, and not integers,
    /// which they take as a `Repr::Int32` of their bits.
    pub fn is_float(self) -> bool {
        matches!(self, TypedArrayElement::Float32 | TypedArrayElement::Float64)
    }

    /// Whether the elements are integers that fit in an int32.
    pub fn is_int32(self) -> bool {
        !matches!(
            self,
            TypedArrayElement::Uint32 | TypedArrayElement::Float32 | TypedArrayElement::Float64
        )
    }
}

/// What an `AtomicsAccess` does to its element, as the function of `Atomics`
/// of the same name does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AtomicsOperation {
    Load,
    Store,
    Add,
    Sub,
    And,
    Or,
    Xor,
    Exchange,
    CompareExchange,
}

impl AtomicsOperation {
    /// How many operands the operation takes after the index.
    pub fn operand_count(self) -> usize {
        match self {
            AtomicsOperation::Load => 0,
            AtomicsOperation::CompareExchange => 2,
            _ => 1,
        }
    }
}

/// How an object stores its indexed elements, as keyed accesses speculate
/// it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ElementsKind {
    /// Packed or holey indexed storage of an object (like an array) with no
    /// indexed accessors and nothing else that interferes with indexed
    /// access.
    Packed,
    Holey,
    /// Like Packed and Holey but also admitting shared, immutable packed
    /// storage. These checks suffice for loads only.
    PackedOrShared,
    HoleyOrShared,
    TypedArray(TypedArrayElement),
}

impl ElementsKind {
    pub fn including_shared(self) -> Self {
        match self {
            Self::Packed => Self::PackedOrShared,
            Self::Holey => Self::HoleyOrShared,
            kind => kind,
        }
    }

    /// The representation of the elements a load produces: a `Repr::Int32`
    /// or `Repr::Float64` number for typed arrays, and a tagged value
    /// otherwise.
    pub fn loaded_repr(self) -> Repr {
        match self {
            ElementsKind::TypedArray(element) if element.is_int32() => Repr::Int32,
            ElementsKind::TypedArray(_) => Repr::Float64,
            _ => Repr::Tagged,
        }
    }

    /// The representation of the value a store takes: a `Repr::Float64` for
    /// float typed arrays, a `Repr::Int32` (whose bits are those of the
    /// element) for other typed arrays, and a tagged value otherwise.
    pub fn stored_repr(self) -> Repr {
        match self {
            ElementsKind::TypedArray(TypedArrayElement::Float32 | TypedArrayElement::Float64) => Repr::Float64,
            ElementsKind::TypedArray(_) => Repr::Int32,
            _ => Repr::Tagged,
        }
    }

    /// Where the values of the elements are.
    pub fn locations(self) -> Locations {
        match self {
            ElementsKind::TypedArray(_) => Locations::BUFFER_BYTES,
            _ => Locations::ELEMENTS,
        }
    }
}

/// An arithmetic or bitwise operation of two operands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    BitwiseAnd,
    BitwiseOr,
    BitwiseXor,
    LeftShift,
    RightShift,
    UnsignedRightShift,
}

impl BinaryOp {
    /// Whether the int32 operation can produce a result that is not an
    /// int32 (see `Op::Int32Binary`).
    pub fn int32_can_overflow(self) -> bool {
        matches!(
            self,
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Mod | BinaryOp::UnsignedRightShift
        )
    }

    /// Whether swapping the operands of the int32 operation keeps its
    /// result. The generic Add is no such operation: it concatenates
    /// strings, and converts its operands in order.
    pub fn is_commutative_on_int32(self) -> bool {
        matches!(
            self,
            BinaryOp::Add | BinaryOp::Mul | BinaryOp::BitwiseAnd | BinaryOp::BitwiseOr | BinaryOp::BitwiseXor
        )
    }

    /// Whether the operation converts its operands with ToInt32.
    pub fn is_bitwise(self) -> bool {
        matches!(
            self,
            BinaryOp::BitwiseAnd
                | BinaryOp::BitwiseOr
                | BinaryOp::BitwiseXor
                | BinaryOp::LeftShift
                | BinaryOp::RightShift
                | BinaryOp::UnsignedRightShift
        )
    }
}

/// A branch on an int32 comparison before branch fusion.
pub struct Int32Branch {
    pub comparison: Comparison,
    pub lhs: NodeId,
    pub rhs: NodeId,
    pub if_true: BlockId,
    pub if_false: BlockId,
}

/// A comparison of two operands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Comparison {
    LessThan,
    LessThanEquals,
    GreaterThan,
    GreaterThanEquals,
    StrictlyEquals,
    StrictlyInequals,
    LooselyEquals,
    LooselyInequals,
    /// The unsigned comparisons of the bits of int32 values, which only
    /// `Op::Int32Compare` and `BranchCondition::Int32` make (see
    /// `Comparison::unsigned()`).
    Below,
    BelowOrEqual,
    Above,
    AboveOrEqual,
}

impl Comparison {
    /// The result of comparing two int32 constants.
    pub fn compare_int32(self, lhs: i32, rhs: i32) -> bool {
        match self {
            Comparison::LessThan => lhs < rhs,
            Comparison::LessThanEquals => lhs <= rhs,
            Comparison::GreaterThan => lhs > rhs,
            Comparison::GreaterThanEquals => lhs >= rhs,
            Comparison::StrictlyEquals | Comparison::LooselyEquals => lhs == rhs,
            Comparison::StrictlyInequals | Comparison::LooselyInequals => lhs != rhs,
            Comparison::Below => lhs.cast_unsigned() < rhs.cast_unsigned(),
            Comparison::BelowOrEqual => lhs.cast_unsigned() <= rhs.cast_unsigned(),
            Comparison::Above => lhs.cast_unsigned() > rhs.cast_unsigned(),
            Comparison::AboveOrEqual => lhs.cast_unsigned() >= rhs.cast_unsigned(),
        }
    }

    /// The comparison of the bits of two int32 values, read as unsigned
    /// integers, that compares them like this one compares the integers.
    pub fn unsigned(self) -> Self {
        match self {
            Comparison::LessThan => Comparison::Below,
            Comparison::LessThanEquals => Comparison::BelowOrEqual,
            Comparison::GreaterThan => Comparison::Above,
            Comparison::GreaterThanEquals => Comparison::AboveOrEqual,
            _ => self,
        }
    }

    /// For the equalities and inequalities: whether they test for equality.
    pub fn equality(self) -> Option<bool> {
        match self {
            Comparison::StrictlyEquals | Comparison::LooselyEquals => Some(true),
            Comparison::StrictlyInequals | Comparison::LooselyInequals => Some(false),
            _ => None,
        }
    }

    pub fn is_loose(self) -> bool {
        matches!(self, Comparison::LooselyEquals | Comparison::LooselyInequals)
    }
}

/// What the runtime creates for a `VirtualObject`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VirtualObjectKind {
    /// A plain object of `shape`, whose properties are the inputs in offset
    /// order.
    Object { shape: CellId },
    /// A closure like the sample in `sample_slot`, of the closure template
    /// the `AllocateFunction` it stands for copies, with the lexical and
    /// private environments in inputs 0 and 1: cell pointers, the latter null
    /// for none.
    Closure { sample_slot: SampleSlot },
}

/// Defines `Op` and `Op::name()`, the name of each variant, so that names cannot drift from the variants. Everything
/// else the compiler knows about an op is in `Op::info()` and `codegen::lowering_info()`.
macro_rules! define_ops {
    (
        $(#[$attribute:meta])*
        pub enum Op<$zone:lifetime> {
            $(
                $(#[$variant_attribute:meta])*
                $variant:ident $(($($tuple:ty),* $(,)?))? $({
                    $($(#[$field_attribute:meta])* $field:ident: $field_type:ty),* $(,)?
                })?
            ),* $(,)?
        }
    ) => {
        $(#[$attribute])*
        pub enum Op<$zone> {
            $(
                $(#[$variant_attribute])*
                $variant $(($($tuple),*))? $({
                    $($(#[$field_attribute])* $field: $field_type),*
                })?
            ),*
        }

        impl Op<'_> {
            /// The name of every op, in order of definition.
            #[cfg(test)]
            pub const NAMES: &'static [&'static str] = &[$(stringify!($variant)),*];

            pub fn name(&self) -> &'static str {
                match self {
                    $(Op::$variant { .. } => stringify!($variant)),*
                }
            }

            /// Writes the named fields of the op as `{:?}` does, each after a space: the text of an op in an IR
            /// dump, after its name, unless the dump writes it in a form of its own (see `ir::dump`).
            pub fn write_fields(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                match self {
                    $(Op::$variant { $($($field,)*)? .. } => {
                        $($(write!(f, " {:?}", $field)?;)*)?
                        Ok(())
                    }),*
                }
            }
        }
    };
}

define_ops! {
    /// What a node does.
    ///
    /// Refinements: a check that exits unless its input 0 passes it (`CheckString`, `CheckObject`, `CheckObjectOrNull`,
    /// `CheckShape`, `CheckValue`, `CheckClosure`, `CheckAccessorFunction`,
    /// `CheckElements`, `CheckTypedArray`, `CheckArray`, `CheckDate`, `CheckNonNegativeInt32`,
    /// `CheckTypedArrayLength`, `CheckUint32IsInt32`,
    /// `CheckIdentityComparable`, `CheckAppendableArray`, `CheckBounds`,
    /// `CheckTypedArrayStorage`, `CheckNotHole`, `CheckInitialized`,
    /// `CheckPropertyAbsenceCacheable`), and a
    /// `Refine` on the edge of a branch, has that input as its value, refined:
    /// known to pass. Nodes that rely on the check take the refined value as their
    /// input instead of the input itself, so that the check is a data dependency
    /// of theirs: passes move or share them exactly when they can move or share
    /// the check. Before register allocation, every use of a refined value
    /// becomes a use of the value it refines (see `edit::remove_refinements()`).
    /// `CheckInt32` refines and unboxes its input at once.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Op<'z> {
        /// A NaN-boxed constant.
        Constant(u64),
        /// Reads frame slot `slot` (a flat operand index).
        LoadSlot {
            slot: u32,
        },
        /// Writes input 0 to frame slot `slot`.
        StoreSlot {
            slot: u32,
        },
        /// One input per block predecessor, in predecessor order.
        Phi,
        /// The `Enter` bytecode: fills the registers and locals with the empty
        /// value, copies the constants into the frame and marks it initialized.
        InitializeFrame,
        /// Makes the frame the running execution context, where other code (the
        /// garbage collector, stack walks, runtime functions) sees it. Direct
        /// calls of compiled functions leave their frame unpublished until it
        /// is. `InitializeFrame` and `EnsureFrameInitialized` publish the frame
        /// too. See `passes::frame_initialization`.
        PublishFrame,
        /// Does what `InitializeFrame` does, unless the frame is initialized
        /// already. See `passes::frame_initialization`.
        EnsureFrameInitialized,
        /// The suspension of the `Yield`, `YieldIteratorResult` and `Await`
        /// bytecodes, right before the `Return` of the yielded or awaited value:
        /// records in the frame where its generator or async function resumes
        /// (`continuation`) and what the value is (`kind`). The `StoreSlot`s
        /// before it put every slot live at the continuation in frame memory,
        /// from where the runtime resumes the frame.
        Suspend {
            continuation: u32,
            kind: SuspendKind,
        },
        /// The environment the environment at the `Repr::Pointer` input 0 is in
        /// (its outer environment), as a `Repr::Pointer`. Environments keep
        /// their outer environment.
        LoadOuterEnvironment,
        /// Binding `index` of the declarative environment at the
        /// `Repr::Pointer` input 0: its value, or the empty value while it is
        /// uninitialized.
        LoadEnvironmentBinding {
            index: u32,
        },
        /// A static immutable binding whose initialization dominates this read. Only the binding
        /// itself is invariant: the object it holds may still change.
        LoadImmutableEnvironmentBinding {
            index: u32,
        },
        /// Stores input 1 into binding `index` of the declarative environment
        /// at the `Repr::Pointer` input 0.
        StoreEnvironmentBinding {
            index: u32,
        },
        /// The tagged cell value of the cell at the `Repr::Pointer` input 0,
        /// which is no object: an environment, as bytecode registers hold it.
        BoxCell,
        /// The `SetLexicalEnvironment` bytecode: input 0, a cell value, becomes
        /// the frame's lexical environment. The node's value is its address, as
        /// a `Repr::Pointer` like `LoadFrameField` gives it.
        SetLexicalEnvironment,
        /// CreateVariableEnvironment also installs the same record as the variable environment.
        SetLexicalAndVariableEnvironment,
        /// The `LeavePrivateEnvironment` bytecode.
        LeavePrivateEnvironment,
        /// What `EnterWithOwnEnvironments` does besides `InitializeFrame`: a frame of a function keeps the function's
        /// private environment and its lexical environment as its variable environment.
        KeepOwnEnvironments,
        /// The `IsCallable` bytecode: a boolean value telling whether input 0 is a function object.
        IsCallable,
        /// `String(value)` of the primitive input 0, through the runtime:
        /// ToString, but the descriptive string of a symbol, or the empty value on overflow.
        PrimitiveToString,
        /// Value of a fulfilled await that may continue in this frame, or the empty value.
        TryAwait,
        /// The builtin `intrinsic` of the `this` value input 0 and the
        /// arguments in the other inputs, of the kinds and representations its
        /// `HelperCall` says, through its runtime helper.
        CallIntrinsic {
            intrinsic: Intrinsic,
        },
        /// Splices a plain dense array through the runtime, or returns the
        /// empty value without observable effects. Inputs: the tagged receiver,
        /// int32 start and delete count, and the tagged values to insert.
        /// The output is the array of the removed elements, or undefined
        /// without `returns_removed`.
        CallArraySplice {
            returns_removed: bool,
        },
        /// ToObject of input 0, a primitive other than undefined and null, as
        /// the builtin function input 1 makes it (in its realm), through the
        /// runtime, or the empty value where that is not the running realm.
        ToObject,
        /// ArrayCreate of the length input 0, a non-negative `Repr::Int32`, as
        /// the Array constructor input 1 makes it (in its realm), through the
        /// runtime, or the empty value where that is not the running realm.
        ArrayCreate,
        /// Runs one bytecode instruction through the interpreter's slow path for
        /// its opcode. The frame is the only input: every slot the instruction
        /// reads is in frame memory, and slots it writes are read back from there.
        /// Conditional jumps produce the `Repr::Int32` offset of the next
        /// instruction to run.
        Generic {
            opcode: OpCode,
            /// The instruction's executable (an index into `Snapshot::executables`)
            /// and its offset there.
            executable: u32,
            pc: u32,
            /// For a `Call` or `CallConstruct`: what it may assume of its callee, the graph's
            /// `generic_calls[call]`.
            call: Option<u32>,
        },
        /// The `Call` instruction at `pc` of `executable`, like `Generic`, but
        /// calling its call feedback's `DirectCallTarget` directly: JIT code
        /// builds the callee's frame the way the interpreter's `Call` fast path
        /// does and enters the callee's JIT code (or the interpreter). Other
        /// callees, and calls the fast path cannot make, go through the
        /// `Generic` slow path.
        ///
        /// With `inlined_frame_bytes`, the call is in an inlined callee and runs
        /// without the frames of the inlined calls it is in: the node's value is
        /// the call's result, the callee's frame names the inlined call site for
        /// stack walks (see `SiteKind::Call`), and the call leaves room
        /// for those frames, of `inlined_frame_bytes`, below the callee's frame,
        /// where its slow paths materialize them.
        ///
        /// The node's inputs are the callee, the `this` value and the arguments,
        /// wherever the register allocator left them. With `stores_operands`,
        /// the node stores them to their frame slots and reads them from there.
        /// The node's value is the call's result. Without inputs (for operands
        /// holding an arguments object the code never created), the node reads
        /// its operands from the frame and writes the result there, like a
        /// `Generic` node.
        ///
        /// The callee it calls is the graph's `direct_call_targets[target]`.
        ///
        /// With `is_proxy_get`, the callee is the `get` trap of a proxy, whose
        /// arguments are the proxy's target, the key and the receiver. The node
        /// checks the trap's result against the target like the proxy's
        /// \[\[Get]] does before anything can leave the code.
        CallDirect {
            executable: u32,
            pc: u32,
            inlined_frame_bytes: u32,
            stores_operands: bool,
            target: u32,
            is_proxy_get: bool,
        },
        /// The `Call` instruction at `pc` of `executable`, like `Generic`, but
        /// calling the graph's `native_call_targets[target]` directly, in the
        /// lightweight frame the interpreter's `Call` fast path builds for raw
        /// native functions. Other callees go through the `Generic` slow path.
        /// `inlined_frame_bytes`, `stores_operands` and the inputs are like
        /// those of a direct call, except that a native call can also take
        /// the arguments straight from spill slots and the compiled
        /// function's frame. Calls without inlined frames check the callee
        /// before this node.
        ///
        /// For a `CallConstruct` instruction, the node constructs its call
        /// feedback's `NativeCallTarget`, whose entry constructs it, in that
        /// frame without a `this` value, and the inputs have none.
        ///
        /// With `through_call`, the callee is `Function.prototype.call`, which
        /// forwards the call to its `this` value, the target: the node calls
        /// it with argument 0 (or undefined) as the `this` value and the other
        /// arguments. Checks before the node exit unless the callee is
        /// `Function.prototype.call` and its `this` value the target. It
        /// always has inputs, and never stores operands.
        CallNative {
            executable: u32,
            pc: u32,
            inlined_frame_bytes: u32,
            stores_operands: bool,
            through_call: bool,
            target: u32,
        },
        /// The `GetById`, `GetLength` or `GetByValue` (for the getter) or
        /// `PutById` (for the setter) at `pc` of `executable`, whose checks
        /// established that the property is an accessor whose `part` is the
        /// raw native function `target`: calls it like `CallNative` calls its
        /// target, with input 0 as the `this` value and input 1 (for the
        /// setter) as the argument. The value is the getter's result (for the
        /// setter, its result too).
        ///
        /// In an inlined callee, the call runs without the frames of the
        /// inlined calls it is in, with `inlined_frame_bytes` like
        /// `CallDirect`'s.
        CallNativeAccessor {
            executable: u32,
            pc: u32,
            inlined_frame_bytes: u32,
            part: AccessorPart,
            target: NativeCallTarget,
        },
        /// The running frame's passed argument count, as a `Repr::Int32`.
        ArgumentCount,
        /// The raw pointer in `field` of the running frame's execution context,
        /// as a `Repr::Pointer`. Nodes take the parts of the execution context
        /// they need as inputs: in the compiled function, loaded with this once
        /// per path until an instruction may replace them (see
        /// `GraphBuilder::frame_field()`), and in inlined callees, whose
        /// execution contexts only exist as SSA values, constants.
        LoadFrameField {
            field: FrameField,
        },
        /// `arguments[i]` of the running frame's arguments object, which was
        /// never created, for the `Repr::Int32` index in input 0: the argument
        /// slot `arguments_base + i`. Exits unless the index is within the
        /// passed arguments.
        LoadArgument {
            arguments_base: u32,
        },
        /// The `Call` instruction at `pc` of `executable`, `f.apply(this_arg, arguments)`
        /// with `Function.prototype.apply` as its callee and the running frame's
        /// arguments object, which was never created, as its last argument: like
        /// a `Generic` call, but calls `f` with the frame's arguments. Or a
        /// `CallWithArgumentArray` of the elements of that object.
        CallForwardingArguments {
            executable: u32,
            pc: u32,
        },
        /// Input 0 as a `Repr::Int32`. Exits with `ExitKind::NotInt32` unless
        /// it is an int32.
        CheckInt32,
        /// The number input 0 as a `Repr::Float64`. Exits with
        /// `ExitKind::BadType` unless it is a number.
        CheckNumber,
        /// The tagged value of the `Repr::Int32` input 0.
        BoxInt32,
        /// The tagged boolean of the `Repr::Bool` input 0.
        BoxBool,
        /// `input 0 op input 1` of two `Repr::Int32` inputs, as a `Repr::Int32`.
        /// Exits with `ExitKind::Overflow` where the result is not an int32:
        /// Add, Sub and Mul on overflow (Mul also on -0), Mod for a zero
        /// divisor and on -0, UnsignedRightShift for results above `i32::MAX`.
        /// Div is no int32 operation.
        Int32Binary {
            op: BinaryOp,
        },
        /// The low 32 bits of `input 0 op input 1` of two `Repr::Int32` inputs,
        /// as a `Repr::Int32`, for Add, Sub, Mul and UnsignedRightShift. Never
        /// exits: the truncation pass makes the int32 operations whose users only
        /// read the low 32 bits of their results these, and Mul is `Math.imul`.
        Int32WrappingBinary {
            op: BinaryOp,
        },
        /// `input 0 comparison input 1` of two `Repr::Int32` inputs, as a
        /// `Repr::Bool`. Equalities and inequalities are strict and loose alike.
        Int32Compare {
            comparison: Comparison,
        },
        /// Whether the tagged inputs 0 and 1 have the same bits (or different
        /// ones, if not `equal`), as a `Repr::Bool`. For values where that is
        /// strict equality: anything but numbers, strings and bigints.
        TaggedEquals {
            equal: bool,
        },
        /// SameValue of the tagged inputs as a boolean. Identical bits suffice even for NaN.
        SameValue,
        /// Strict equality of the tagged inputs, or inequality if not `equal`,
        /// as a `Repr::Bool`, through the runtime.
        StrictlyEquals {
            equal: bool,
        },
        /// Exits with `ExitKind::BadElements` unless input 0 is an object with
        /// elements of `kind`. An array without indexed storage qualifies
        /// as packed with zero capacity. For `ElementsKind::Holey`, packed ones qualify too.
        /// Input 1 is the `CellAddress` of input 0.
        CheckElements {
            kind: ElementsKind,
        },
        /// Exits with `ExitKind::BadElements` unless input 0 is a typed array,
        /// of any kind.
        CheckTypedArray,
        /// Exits with `ExitKind::BadType` unless input 0 is an object with
        /// the magical length property of an array. Input 1 is its
        /// `CellAddress`.
        CheckArray,
        /// Exits with `ExitKind::BadType` unless input 0 is a Date object,
        /// one with a `[[DateValue]]` internal slot, of any realm.
        CheckDate,
        /// Exits with `ExitKind::BadShape` unless the object in input 0 has no
        /// other properties than those of its shape, for the names a
        /// `GetMissingProperty` cache entry can be for, like the interpreter
        /// checks before it relies on such an entry (see
        /// `Object::is_cacheable_for_property_absence()` in the runtime).
        CheckPropertyAbsenceCacheable,
        /// The `Repr::Int32` input 0, checked to be nonnegative. Exits with
        /// `ExitKind::Overflow` for unsigned counts above i32::MAX.
        CheckNonNegativeInt32,
        /// The cached typed array length, checked to be positive as an int32.
        /// A zero may also mean the getter has to compute the length.
        CheckTypedArrayLength,
        /// The `Repr::Int32` input 0, the bits of a uint32, checked to be an
        /// int32 too. Exits with `ExitKind::NotInt32`: this is what a
        /// `CheckFloat64Int32` of the double of the uint32 checks.
        CheckUint32IsInt32,
        /// The length of the typed array at the `Repr::Pointer` input 0, as a
        /// `Repr::Int32`, or 0 if its data is not cached (because its buffer is
        /// detached or resizable), and at most 2^31, which no int32 index
        /// reaches: how many elements `LoadElementAt` and `StoreElementAt`
        /// may access, compared with the index as unsigned.
        LoadTypedArrayLength,
        /// The cached offset of the typed array at the `Repr::Pointer` input 0
        /// within the primitive storage cage, as a `Repr::Pointer`. It may be
        /// invalid: accesses must first check the index against
        /// `LoadTypedArrayLength`, which is zero without cached storage.
        LoadTypedArrayDataOffset,
        /// Like `LoadTypedArrayLength`, and also the length of a typed array
        /// of a fixed-length SharedArrayBuffer in a shared store, whose data
        /// is not cached, so that only the atomic accesses of compiled code
        /// reach it (see `AtomicsAccess`).
        LoadAtomicTypedArrayLength,
        /// Like `LoadTypedArrayDataOffset`, and also the offset of the data of
        /// a typed array of a fixed-length SharedArrayBuffer in a shared store:
        /// that of the store, which never moves, plus the typed array's byte
        /// offset. Accesses check the index against
        /// `LoadAtomicTypedArrayLength` first.
        LoadAtomicTypedArrayDataOffset,
        /// The `TypedArrayBase::Kind` of the typed array at the
        /// `Repr::Pointer` input 0, as a `Repr::Int32`, which never changes.
        LoadTypedArrayKind,
        /// The handler of the proxy at the `Repr::Pointer` input 0, whose shape
        /// is checked, as an object value. Exits if the proxy is revoked.
        LoadProxyHandler,
        /// The target of the proxy at the `Repr::Pointer` input 0, whose shape
        /// is checked, as an object value. Exits if the proxy is revoked.
        LoadProxyTarget,
        /// The `[[DateValue]]` of the Date object at the `Repr::Pointer` input
        /// 0, the address of what a `CheckDate` or a branch on
        /// `BranchCondition::Date` checked, as a `Repr::Float64`: a time
        /// value, or NaN for an invalid date.
        LoadDateValue,
        /// The address of the elements of a typed array whose storage offset is
        /// the `Repr::Pointer` input 0: the primitive storage cage base plus the
        /// offset masked into the cage, as a `Repr::Pointer`. Whatever the
        /// offset, accesses at a zero-extended 32-bit index scaled by at most 8
        /// from it stay within the cage or the guard region past it.
        ///
        /// NB: The address keeps neither the typed array nor its buffer alive: the garbage collector finds cells through
        ///     addresses of them or into them, and the cage holds no cells. Whatever accesses memory through it takes the address of the typed array as an input too
        ///     (see `LoadElementAt`), so that the typed array is live wherever its storage is accessed.
        TypedArrayDataAddress,
        /// The `Repr::Pointer` storage offset input 0, checked to be valid.
        /// Exits with `ExitKind::OutOfBounds` if it is invalid, so a captured
        /// typed array's fixed length can be used until its storage changes.
        CheckTypedArrayStorage,
        /// The `Repr::Int32` index input 0, which is known to be below the
        /// `Repr::Int32` count input 1 (as an unsigned number) from here on.
        /// Exits with `ExitKind::OutOfBounds` where it is not.
        CheckBounds,
        /// Exits unless the unsigned limit (input 0) is at most the unsigned count (input 1).
        CheckLoopLimit,
        /// Like `CheckLoopLimit`, but a failure only disables guards for
        /// indices relative to the start of the loop.
        CheckSliceLimit,
        /// Like `CheckBounds`, with two counts, the `Repr::Int32` inputs 1 and
        /// 2, which the index must both be below.
        CheckBothBounds,
        /// Like `CheckBounds`, comparing the index (input 0) directly with
        /// the cached length of the typed array at the address in input 1.
        CheckTypedArrayBounds,
        /// Element input 1 (a `Repr::Int32` index, which must be below the
        /// object's `LoadElementsLength` and `LoadElementsCapacity`, or its
        /// `LoadTypedArrayLength`) of the object at the `Repr::Pointer` input 0,
        /// whose elements are of `kind`, in `kind.loaded_repr()`. For typed
        /// arrays, input 0 is instead their `TypedArrayDataAddress`, and the
        /// last input is the `Repr::Pointer` address of the typed array, which
        /// no code reads: it keeps the typed array, and so the storage that
        /// the data address points into, alive up to the access, wherever
        /// the data address was computed. A hole of holey elements is the
        /// empty value.
        LoadElementAt {
            kind: ElementsKind,
        },
        /// Stores input 2, in `kind.stored_repr()`, as the element at index
        /// input 1 (like for `LoadElementAt`) of the object at the
        /// `Repr::Pointer` input 0, whose elements are of `kind`. For typed
        /// arrays, input 0 is instead their `TypedArrayDataAddress`, and the
        /// last input is the address of the typed array, like for
        /// `LoadElementAt`.
        StoreElementAt {
            kind: ElementsKind,
        },
        /// The value of `element` in the bytes of a DataView from input 1, a
        /// `Repr::Int32` byte index that must be below the view's
        /// `LoadTypedArrayLength` (its byte length), back to `element.size()`
        /// bytes before it, in little-endian byte order where the
        /// `Repr::Int32` input 2 is not zero and in big-endian order where it
        /// is: a `Repr::Float64` of floats, and a `Repr::Int32` of the bits of
        /// integers, sign-extended for signed ones. Bounds checks refine the
        /// index of the last byte, so the load depends on them. Input 0 is the
        /// view's `TypedArrayDataAddress`, and the last input the
        /// `Repr::Pointer` address of the view, like for `LoadElementAt`. It
        /// reads the elements of the buffer, which typed arrays may share.
        LoadDataViewValue {
            element: TypedArrayElement,
        },
        /// Stores input 2, a `Repr::Float64` for floats and a `Repr::Int32`
        /// of the bits of integers otherwise, as an `element` in the bytes of
        /// a DataView, in the byte order of input 3. The other inputs are
        /// those of `LoadDataViewValue`. It writes the elements of the buffer.
        StoreDataViewValue {
            element: TypedArrayElement,
        },
        /// `op` on the `element` (an integer type) at index input 1, a
        /// `Repr::Int32` below the typed array's `LoadAtomicTypedArrayLength`,
        /// sequentially consistent with every other atomic access: input 0 is
        /// the typed array's `TypedArrayDataAddress` (of a
        /// `LoadAtomicTypedArrayDataOffset`), then come the `Repr::Int32`
        /// operands of `op` (the value of a store or a read-modify-write, the
        /// expected and the replacement value of a compare-exchange), of which
        /// the low bytes count, and the last input is the `Repr::Pointer`
        /// address of the typed array, like for `LoadElementAt`. Its value
        /// (but for stores) is the old element as a `Repr::Int32`: the bits of
        /// a Uint32, and the others sign- or zero-extended. It reads the
        /// bytes of buffers and writes `Locations::SYNCHRONIZED`, even a
        /// load: another thread may have written the elements and changed the
        /// time zone by the time it synchronizes with that thread.
        AtomicsAccess {
            op: AtomicsOperation,
            element: TypedArrayElement,
        },
        /// The hint of `Atomics.pause()` that the code spins in a loop waiting
        /// for another thread. It lets time pass, which `HOST_TIME` stands for.
        SpinLoopHint,
        /// The tagged input 0, which is known to be no hole (the empty value
        /// `LoadElementAt` finds there) from here on. Exits with
        /// `ExitKind::OutOfBounds` where it is one.
        CheckNotHole,
        /// The tagged input 0, the value of a binding or local variable, which
        /// is known to be initialized (not the empty value) from here on. Exits
        /// with `ExitKind::Uninitialized` where it is not.
        CheckInitialized,
        /// The address of the cell in the tagged input 0, as a `Repr::Pointer`,
        /// or any address in the heap region if it holds none.
        /// Nodes accessing an object take it as an extra input, so that one
        /// decoding of the tagged value serves all of them.
        CellAddress,
        /// A new plain object of `shape` (see `ObjectAllocationInfo`), whose
        /// `property_count` named properties are all `undefined`, with room for
        /// `reserve` (at least `property_count`) properties inline, for the
        /// properties `AddNamed` nodes add to it. Allocates inline when the
        /// object fits a size class, and through the runtime otherwise. The node
        /// only allocates: nothing else happens, and nothing can see the object
        /// before it is stored somewhere.
        AllocateObject {
            shape: CellId,
            property_count: u32,
            reserve: u32,
        },
        /// Stores input 1 into named property `offset` of the object in input
        /// 0, made by an `AllocateObject` with a shape that has the property as
        /// a writable data property, and seen by nothing but the code
        /// initializing it (an object literal's own `InitObjectLiteralProperty`
        /// instructions), so its shape is still that one. Input 2 may be the
        /// `CellAddress` of input 0.
        InitializeNamed {
            offset: u32,
        },
        /// An object that escape analysis replaced by its inputs, as an exit
        /// needs it: the runtime creates it as `kind` says when the exit is
        /// taken. Frame states refer to it; it is in no block and has no code.
        /// An input may be another virtual object. Every frame state refers to
        /// the object the allocation node `allocation` made with a virtual
        /// object of its own, and `allocation` tells the runtime they are the
        /// same object.
        VirtualObject {
            kind: VirtualObjectKind,
            allocation: NodeId,
        },
        /// A new array in the compiled code's realm (see `ArrayAllocationInfo`).
        /// Its `count` packed elements are either all `undefined` or supplied
        /// by an immutable storage cell with exactly that many elements.
        AllocateArray {
            count: u32,
            shared: Option<CellId>,
        },
        /// Stores input 1 into element `index` of the array in input 0, made by
        /// an `AllocateArray` with more elements, and seen by nothing but the
        /// code initializing it (an array literal's own instruction).
        InitializeElement {
            index: u32,
        },
        /// A new closure of the `NewFunction` of `shared_function_data_index`
        /// of snapshot executable `executable` (the compiled function's, or
        /// an inlined one's), a copy of its closure template (see
        /// `FunctionAllocationInfo`) with the lexical environment (a cell
        /// pointer) in input 0 and the private environment in input 1. Like
        /// `AllocateObject`, the node only allocates. `sample_slot` holds the
        /// sample of the template. `legacy_caller` tells whether the frames of
        /// inlined calls of the closure show it as the legacy "caller" of the
        /// functions they call.
        AllocateFunction {
            executable: u32,
            shared_function_data_index: u32,
            sample_slot: SampleSlot,
            legacy_caller: bool,
        },
        /// A new declarative environment with `layout`, from its template (see
        /// `LexicalEnvironmentTemplateSnapshot`), with the environment (a cell
        /// value) in input 0 as its parent. Like `AllocateObject`, the node only
        /// allocates.
        AllocateEnvironment {
            layout: u32,
        },
        /// Like `AllocateEnvironment`, but the function environment of the
        /// running frame, with the `this` value in input 1.
        AllocateFunctionEnvironment {
            layout: u32,
        },
        /// `Array.prototype.slice.call(arguments, start)` with the running
        /// frame's arguments object, which was never created, and the start in
        /// input 0: an array of the passed arguments from `start` on, made by
        /// `RuntimeInfo::slice_arguments`. Exits unless the start is an int32.
        SliceArguments,
        /// Exits with `ExitKind::BadType` unless input 0 or input 1 is an
        /// object, a symbol, a boolean, undefined or null: a value strictly
        /// equal to exactly the values with the same bits.
        CheckIdentityComparable,
        /// Exits if the two tagged values have the same bits. Loop invariant code
        /// motion uses this to keep a store from changing a hoisted load.
        CheckNoAlias,
        /// Exits unless input 0 is a primitive string.
        CheckString,
        /// Exits unless input 0 is an object.
        CheckObject,
        /// Exits unless input 0 is an object or null.
        CheckObjectOrNull,
        /// Exits with `ExitKind::BadClosure` unless input 0 is an ECMAScript
        /// function object with the `SharedFunctionInstanceData` `shared_data`:
        /// a closure of the function the code inlines.
        CheckClosure {
            shared_data: CellId,
        },
        /// The lexical environment (or with `private`, the private environment)
        /// of the ECMAScript function at the `CellAddress` input 0, which stays
        /// the same for the function's lifetime, as a `Repr::Pointer` like
        /// `LoadFrameField` gives it.
        LoadFunctionEnvironment {
            private: bool,
        },
        /// Exits with `kind` unless input 0 is the NaN-boxed value `expected`.
        CheckValue {
            expected: u64,
            kind: ExitKind,
        },
        /// Input 0, with the empty value replaced by `undefined`.
        EmptyToUndefined,
        /// `typeof` of input 0: one of the strings of `TypeofStrings`.
        Typeof,
        /// Whether `typeof` of input 0 is the string of `kind` (or not, if not
        /// `equal`), as a `Repr::Bool`.
        TypeofIs {
            kind: TypeofKind,
            equal: bool,
        },
        /// Exits unless the object in input 0 has one of `shapes`. An optional
        /// input 1 is the object's `CellAddress`.
        CheckShape {
            shapes: &'z [ShapeCheck],
        },
        /// The number of named properties on the shape of the object
        /// at input 0 (a `CellAddress`). Exits unless the shape has only
        /// default string properties. The result can exceed i32::MAX.
        LoadDefaultPropertyCount,
        /// Exits unless the `WatchpointSet` cell `validity` is still valid.
        CheckPrototypeChainValid {
            validity: CellId,
        },
        /// The [[Prototype]] of input 0, or the prototype of its wrapper in the realm of `executable`
        /// for a primitive if given. Empty where the builtin must handle the lookup, including proxies.
        GetPrototypeOf { executable: Option<u32> },
        /// Whether the `[[Prototype]]` chain of input 0 contains input 1, like
        /// the loop of OrdinaryHasInstance: false for values that are not
        /// objects, as a `Repr::Bool`. Exits with `ExitKind::BadType` unless
        /// input 1 is an object, and where an object of the chain does not have
        /// the ordinary `[[GetPrototypeOf]]`.
        HasInPrototypeChain,
        /// Exits with `ExitKind::Invalidated` if the code was invalidated
        /// because something it depends on (see `Graph::dependencies`) stopped
        /// holding. Costs nothing: it is a no-op that the runtime replaces with
        /// a jump to its exit when it invalidates the code. The code only needs
        /// one where it relies on its dependencies after other code ran, which
        /// is the only way they can stop holding.
        AssumeValid,
        /// An `AssumeValid` after an instruction whose calls run code that may
        /// read the legacy `arguments` of the frames of inlined calls the
        /// instruction is in. Where those arguments are objects the code never
        /// allocated, the runtime creates them for that code and invalidates the
        /// code, so that the frame exits here and continues with the very objects
        /// that code read. Escape analysis makes it an `AssumeValid` after calls
        /// whose frame states have such objects, and removes the others (see
        /// `Graph::legacy_arguments_guards`). Until then it is no `AssumeValid`,
        /// so that check elimination does not rely on it.
        AssumeLegacyArgumentsUnread,
        /// Exits with `ExitKind::Interrupted` if another thread interrupted the
        /// VM (`Vm::request_interrupt()`), which raised the native stack limit
        /// past the stack pointer. Every loop back edge has one, right before the
        /// instruction that jumps back, where the interpreter stops. Calls need
        /// none: the same limit sends every call and entry to the interpreter.
        CheckInterrupt,
        /// Loads binding `index` of the global declarative environment
        /// `environment`. Exits with `ExitKind::BadShape` if it is still
        /// uninitialized.
        LoadGlobalBinding {
            environment: CellId,
            index: u32,
        },
        /// Stores input 0 into the mutable binding `index` of the global
        /// declarative environment `environment`. Exits with
        /// `ExitKind::BadShape` if it is still uninitialized.
        StoreGlobalBinding {
            environment: CellId,
            index: u32,
        },
        /// Exits with `ExitKind::UnexpectedValue` unless the named property at
        /// `offset` of the object in input 0 is an accessor whose getter or
        /// setter (`part`) is the function `function`. Accessors can get other
        /// functions in place. Input 1 is the object's `CellAddress`.
        CheckAccessorFunction {
            offset: u32,
            part: AccessorPart,
            function: CellId,
        },
        /// The getter or setter (`part`) of the accessor in the named property
        /// at `offset` of the object in input 0, as an object value. Exits
        /// unless the property holds an accessor with that part. Input 1 is the
        /// object's `CellAddress`.
        LoadAccessorFunction {
            offset: u32,
            part: AccessorPart,
        },
        /// Checks the receiver class and reads its field. Input 0 is the receiver's CellAddress.
        /// A tagged result is always an object or null. Scalar loads produce unboxed values.
        /// Exits before the access if the native getter needs to run.
        LoadDirectGetter {
            getter: CellId,
            descriptor: &'static DirectGetter,
        },
        /// Loads the named property at `offset` of the object in input 0. Exits
        /// if the property holds an accessor, unless checks before it ensure
        /// that it `holds_data`. An optional input 1 is the object's
        /// `CellAddress`.
        LoadNamed {
            offset: u32,
            holds_data: bool,
        },
        /// Adds a property to the object in input 0 (whose `CellAddress` is
        /// input 2), made by an `AllocateObject` with room for it, which has the
        /// shape `shape` transitions from: stores input 1 into the property at
        /// `offset` (the shape's last one, of `property_count`), then gives the
        /// object `shape`. Checks before it ensure the object's old shape and
        /// that adding the property sets nothing in its prototype chain.
        AddNamed {
            offset: u32,
            shape: CellId,
            property_count: u32,
        },
        /// Stores input 1 into the named property at `offset` of the object in
        /// input 0, which already exists. Exits if the property holds an accessor,
        /// unless checks before it ensure that it `holds_data`. An optional input
        /// 2 is the object's `CellAddress`.
        StoreNamed {
            offset: u32,
            holds_data: bool,
        },

        // Control nodes. Each block ends with exactly one of these.
        Jump {
            target: BlockId,
        },
        /// Branches on input 0.
        Branch {
            condition: BranchCondition,
            if_true: BlockId,
            if_false: BlockId,
        },
        /// Continues at `if_true` if the `Repr::Int32` input 0 equals `pc`, and
        /// at `if_false` otherwise.
        BranchOnPc {
            pc: u32,
            if_true: BlockId,
            if_false: BlockId,
        },
        /// Continues at the block of `targets` for the first of `shapes` that the
        /// object in input 0 has, or exits if it has none of them. There is one
        /// block for each shape. An optional input 1 is the object's
        /// `CellAddress`.
        ShapeSwitch {
            shapes: &'z [ShapeCheck],
            targets: &'z [BlockId],
        },
        /// Continues at the block of `targets` for the one of `cases` that the
        /// `Repr::Int32` input 0 equals, or at the last block of `targets`,
        /// which comes after those of the cases, if it equals none. The cases
        /// are in ascending order, without duplicates.
        Int32Switch {
            cases: &'z [i32],
            targets: &'z [BlockId],
        },
        /// Returns input 0 from the function, as is: the `End` bytecode, and the
        /// `Return` bytecode of a value whose empty value became `undefined`.
        Return,
        /// Unconditionally exits to the interpreter (eager exit).
        Exit {
            kind: ExitKind,
        },
        /// Control never reaches the end of this block, for example after a
        /// generic `Throw`.
        Unreachable,

        /// Input 0, refined: the same value, at the head of a block that only
        /// one edge reaches, the edge of a branch on `condition` of the inputs
        /// (the same as the branch's) where the condition is `holds`. Nodes that
        /// rely on the condition take the refinement as their input instead of
        /// input 0, which ties them to the branch as a data dependency: passes
        /// move or share them exactly when they can move or share the
        /// refinement, and refinements stay at the head of their block. Code
        /// generation sees none: refinements are removed after the passes.
        Refine {
            condition: BranchCondition,
            holds: bool,
        },

        /// Runs one bytecode instruction through the interpreter's slow path for
        /// its opcode, with the values of the operands the slow path reads as
        /// inputs, in the order of its layout (see `bytecode::slow_path_layout()`):
        /// the fields that are not outputs, then the array's elements. Its value
        /// is the instruction's first output (`SlowPathOutput` nodes right after
        /// it give the others), or for a conditional jump, the slow path's
        /// control word, which `BranchOnPc` tests.
        ///
        /// With `saves_registers`, the node is in a cold block that the code
        /// built for the instruction branches to where it does not handle the
        /// operands, with the instruction's eager frame state, and it keeps every
        /// value in its register: it saves the registers the call clobbers and
        /// restores them afterwards, so it is no call for the register
        /// allocator. In an inlined callee, its slow path runs in frames
        /// materialized from the frame state first.
        ///
        /// Otherwise it is a call, which runs the instruction in place of any
        /// code of the compiled function for it, with a frame state after the
        /// instruction like a `Generic` node's. Its outputs that live in frame
        /// memory (see `builder::is_ssa_slow_path_output()`) are stored there,
        /// and it has no value if the first one does.
        CallSlowPath {
            opcode: OpCode,
            /// The instruction's executable (an index into `Snapshot::executables`)
            /// and its offset there.
            executable: u32,
            pc: u32,
            saves_registers: bool,
            /// For a `Call` or `CallConstruct`: what it may assume of its callee, the graph's
            /// `generic_calls[call]`.
            call: Option<u32>,
        },
        // Numbers and strings.
        /// The low 32 bits of the tagged input as a `Repr::Int32`. The
        /// preceding test decides whether it must be an int32 or may be
        /// another value whose low bits are its ToInt32.
        UnboxInt32,
        /// The absolute value of the `Repr::Int32` input 0, which must not be
        /// `i32::MIN`, as a `Repr::Int32`.
        Int32Abs,
        /// The number of leading zero bits of the `Repr::Int32` input 0, 32
        /// for zero, as a `Repr::Int32`: `Math.clz32` of its bits.
        Int32CountLeadingZeros,
        /// The smaller and the larger of the `Repr::Int32` inputs 0 and 1, as a
        /// `Repr::Int32`.
        Int32Min,
        Int32Max,
        /// The smaller of the `Repr::Int32` inputs 0 and 1 as unsigned numbers,
        /// as a `Repr::Int32`.
        Uint32Min,
        /// The `Repr::Float64` of the `Repr::Int32` input 0.
        Int32ToFloat64,
        /// The `Repr::Int32` 0 or 1 of the `Repr::Bool` input 0, like ToInt32
        /// of a boolean.
        BoolToInt32,
        /// The `Repr::Float64` of the tagged input 0, which must be a double:
        /// the refinement of a branch on `BranchCondition::Double`.
        UnboxDouble,
        /// The tagged number of the `Repr::Float64` input 0, like
        /// `JS::Value(double)`: an int32 if it is one (but not -0), with NaN
        /// canonicalized.
        BoxFloat64,
        /// `op` of the `Repr::Float64` input 0, as a `Repr::Float64`.
        Float64Unary {
            op: Float64UnaryOp,
        },
        /// `input 0 op input 1` of two `Repr::Float64` inputs, as a
        /// `Repr::Float64`, for Add, Sub, Mul and Div.
        Float64Binary {
            op: BinaryOp,
        },
        /// `Math.min` and `Math.max` of the `Repr::Float64` inputs 0 and 1, as a
        /// `Repr::Float64`: NaN if either is NaN, and -0 below +0.
        Float64Min,
        Float64Max,
        /// `Math.<function>` of the `Repr::Float64` inputs (as many as
        /// `Float64Function::argument_count()` says), as a `Repr::Float64`,
        /// through the runtime's function of doubles for it (see
        /// `RuntimeInfo::float64_functions`), which only computes. `Random`
        /// and `DateNow` take no number (see `Float64Function`).
        CallFloat64Function {
            function: Float64Function,
        },
        /// `input 0 comparison input 1` of two `Repr::Float64` inputs, as a
        /// `Repr::Bool`: false if either is NaN, but for the inequalities.
        /// Equalities are strict and loose alike.
        Float64Compare {
            comparison: Comparison,
        },
        /// ToInt32 of the `Repr::Float64` input 0, as a `Repr::Int32`: its
        /// integral part modulo 2^32, and 0 for NaN and the infinities.
        Float64ToInt32,
        /// ToUint8Clamp of the numeric `Repr::Float64` input 0, as a `Repr::Int32`.
        Float64ToUint8Clamped,
        /// The `Repr::Float64` input 0 as a `Repr::Int32`. Exits with
        /// `ExitKind::NotInt32` unless it is an int32 (and not -0): what a
        /// `CheckInt32` of its `BoxFloat64` does, without the boxing.
        CheckFloat64Int32,
        /// The `Repr::Float64` of the bits of the `Repr::Int32` input 0, as an
        /// unsigned integer.
        Uint32ToFloat64,
        /// The address of the string input 0, as a `Repr::Pointer`, like
        /// `CellAddress` of objects.
        StringAddress,
        /// The length in code units of the string whose address is input 0, as
        /// a `Repr::Int32`.
        StringLength,
        /// The code unit at the in-bounds index input 1 in the string
        /// at address input 0, or -1 if the storage cannot be read
        /// directly. A miss can be reused even after the string has
        /// resolved, since it just asks the caller to use the fallback.
        LoadStringCodeUnit,
        /// Like `LoadStringCodeUnit`, decoding a pair if both units are
        /// within the string's length in code units (input 2).
        LoadStringCodePoint,
        /// The VM's string of the code unit input 0, a `Repr::Int32` in 0..256
        /// (see `RuntimeInfo::fast_paths.single_latin1_character_strings`).
        SingleCharacterString,
        /// The code unit order of the strings at addresses 0 and 1 as a `Repr::Int32`
        /// (negative, zero or positive).
        StringOrder,
        /// Equality of the strings 0 and 1, or inequality if not `equal`, as a
        /// `Repr::Bool`. May compare their contents through the runtime.
        StringsEqual {
            equal: bool,
        },
        /// `StringsEqual` for string 0 and value 1, which need not be a string.
        /// String 0 is known to be interned if `interned`, and to be the short
        /// string with the storage word `short_string` if that is not 0.
        StringEqualsValue {
            equal: bool,
            interned: bool,
            short_string: u64,
        },
        /// The concatenation of the strings 0 and 1, or the empty value where
        /// only the slow path makes it. An empty string concatenates to the
        /// other one; a rope string is allocated inline, or by the runtime where
        /// there is no local free cell (see `RopeAllocationInfo`), but for
        /// results short enough to be short
        /// strings, which come from the VM's cache of fly strings (when both
        /// strings are short). If `key`, the string is the key of a property
        /// access or a part of one (see `passes::key_strings`): instead of a
        /// new rope string, it is the string that the same two strings made
        /// when it was a key before, where the VM remembers that (see
        /// `RuntimeLayout::key_concatenation_cache`).
        ConcatenateStrings {
            key: bool,
        },
        /// The VM's string of the `Repr::Int32` input 0, from its caches of the
        /// strings of non-negative integers, or the empty value if they have
        /// none.
        IntegerToString,

        // Arrays.
        /// Exits with `ExitKind::SlowPath` unless input 0 is an array that
        /// `Array.prototype.push` appends to without any observable step: an
        /// extensible array with a writable length, no proxy target, with dense
        /// indexed storage or none yet, whose prototype is the realm's
        /// `%Array.prototype%`. The code depends on arrays inheriting no
        /// elements from there. Input 1 is the `CellAddress` of input 0. The
        /// node's value is input 0, refined.
        CheckAppendableArray,
        /// The number of indexed elements of the object at the `Repr::Pointer`
        /// input 0 (its array-like size), as a `Repr::Int32`.
        LoadElementsLength,
        /// How many elements the packed or holey indexed storage of the object
        /// at the `Repr::Pointer` input 0, which has such storage or none, has
        /// room for, as a `Repr::Int32`: 0 without storage, and at most
        /// `i32::MAX`.
        LoadElementsCapacity,
        /// The ordinary element of the object at input 0 at the index in input 1, or the empty value
        /// for a hole or an index outside the storage capacity. For shared storage the index must already
        /// be below the length, since a truncation can leave elements in that storage.
        LoadElementOrEmpty,
        /// Like an ordinary `LoadElementAt`, exiting unless the index is below both the length and the capacity.
        LoadElementChecked,
        /// Stores the tagged input 2 as the element of the object at the
        /// `Repr::Pointer` input 0 at the `Repr::Int32` index input 1, which is
        /// its number of elements and below their capacity, and counts the
        /// element. The node's value is the new number of elements, as a
        /// `Repr::Int32`.
        AppendElement,
        /// Takes the last element of the object at the `Repr::Pointer` input 0,
        /// whose dense elements number one more than the `Repr::Int32` input 1,
        /// which is below their capacity: stores the empty value in its place
        /// and counts the elements as input 1, like the runtime does where it
        /// keeps the elements (see `Object::truncate_indexed_elements()`). The
        /// node's value is the element or the empty value for a hole.
        PopElement,
        /// `Array.prototype.push` of the tagged input 1 to the array input 0, of
        /// a kind `CheckAppendableArray` accepts, through
        /// `RuntimeInfo::array_push`, which grows its elements. It saves the
        /// registers the call clobbers and restores them afterwards, so it is no
        /// call for the register allocator. The node's value is the new length.
        CallArrayPush,
        /// Stores the tagged input 2 at the `Repr::Int32` index input 1, below
        /// the length of the elements at the `Repr::Pointer` input 0. The runtime
        /// copies shared storage before writing and grows holey storage as
        /// needed, possibly changing its kind. The index is either present
        /// or `BranchCondition::HoleFillableArray` established that filling
        /// a hole runs no code. Saves registers like `CallArrayPush`.
        CallStoreIndexedElement,

        // For-of loops over arrays.
        /// `RuntimeInfo::open_array_iteration` of the tagged iterable input 0:
        /// the iterable, where `GetIterator` iterates it in fast array mode, or
        /// the empty value. It saves the registers the call clobbers and restores
        /// them afterwards, so it is no call for the register allocator.
        OpenArrayIteration,
        /// The cached keys of the object in tagged input 0, or empty on a
        /// miss. Saves registers across the call like `OpenArrayIteration`.
        OpenPropertyIteration,
        /// The `[[IteratedArrayLike]]` of the array iterator at the
        /// `Repr::Pointer` input 0, as a tagged value: the array, or `undefined`
        /// once the iterator is done.
        LoadArrayIteratorArray,
        /// The low 32 bits of the `[[ArrayLikeNextIndex]]` of the array iterator
        /// at the `Repr::Pointer` input 0, as a `Repr::Int32`. Iterators over
        /// arrays have indices below 2^32.
        LoadArrayIteratorIndex,
        /// Sets the `[[ArrayLikeNextIndex]]` of the array iterator at the
        /// `Repr::Pointer` input 0 to the non-negative `Repr::Int32` input 1.
        StoreArrayIteratorIndex,
        /// Sets the `[[IteratedArrayLike]]` of the array iterator at the
        /// `Repr::Pointer` input 0 to `undefined`, which makes it done.
        FinishArrayIterator,

        // For-in loops.
        /// The unsigned number of keys of the property iterator cache at input 0, as a `Repr::Int32`.
        LoadPropertyIteratorKeyCount,
        /// The key at the `Repr::Int32` index input 1, below their number, of
        /// the property iterator cache at input 0.
        LoadPropertyIteratorKey,

        // Slow paths.
        /// Output `index` of the `CallSlowPath` input 0, whose value is output
        /// 0: the operands its instruction writes, in the order of the slow
        /// path's layout (see `bytecode::slow_path_layout()`), operands it reads
        /// and writes included. It comes right after that node, in its block.
        SlowPathOutput {
            index: u8,
        },

        // Keyed access and `length`.
        /// The data property (own, or of an unchanged prototype chain), or
        /// `undefined` for a missing property, that property lookup cache
        /// `cache` of executable `executable` has for the tagged input 0, like
        /// the interpreter's `GetById` handler finds it: for objects, for their
        /// shape, and for strings, numbers and booleans, for the shape of their
        /// prototype. The empty value if the cache has none, or for other
        /// values. Probing the cache is one step: its entries change as the
        /// interpreter runs. `property` is the index of the property's name in
        /// the executable's property key table, or `u32::MAX` if the access
        /// has none there: megamorphic caches with one also look in the VM's
        /// keyed property lookup cache, which the runtime fills for them.
        /// Where the property is an accessor whose getter is one of the raw
        /// native functions of `native_getters` and input 0 is an object, the
        /// probe reads the field of a direct getter after checking the
        /// receiver's class, and returns the accessor for the others, whose
        /// calls the graph makes.
        ProbePropertyCache {
            executable: u32,
            cache: u32,
            property: u32,
            native_getters: &'z [(CellId, Option<&'static DirectGetter>)],
        },
        /// The object returned by a host object's indexed getter (tagged receiver, int32 index), or
        /// the empty sentinel on a miss. An out-of-bounds index may name an inherited property.
        /// With `reads_past_end`, an index at or past the length the collection knows reads
        /// `undefined` where the receiver's prototype and %Object.prototype% after it have no
        /// indexed properties and nothing that may interfere with indexed property access.
        ProbeDirectIndexedGetter { reads_past_end: bool },
        /// The value of the data property (or, for a missing property, `undefined`) that the string or symbol input 1
        /// names on the object in input 0, or on the prototype of the number or boolean there, where keyed property
        /// lookup cache `cache` of executable `executable` or the VM's keyed lookup cache has it, or the empty value.
        /// Accessors whose getters are among `native_getters` give what they give in `ProbePropertyCache`. Where the
        /// key is a for-in loop's key at an index (see `LoadPropertyIteratorKey`), inputs 2 and 3 are its property
        /// iterator cache address and that index, and objects of the shape the cache has read the property at the
        /// offset it has for the key first.
        ProbeKeyedCache {
            executable: u32,
            cache: u32,
            native_getters: &'z [(CellId, Option<&'static DirectGetter>)],
        },
        /// Stores input 1 into the writable own data property of the object in
        /// input 0 (or adds it) that an entry of property lookup cache `cache`
        /// of executable `executable` has for the object's shape, like the
        /// interpreter's handler of the `PutById` or `DefineField` instruction
        /// as a `Repr::Bool` telling whether it did. Other values than
        /// objects are not stored to. `property` is the index of the property's
        /// name in the executable's property key table, or `u32::MAX` for
        /// anything but normal puts: megamorphic caches with one also look in
        /// the VM's keyed store cache, which the runtime fills for them.
        ProbePropertyStore {
            executable: u32,
            cache: u32,
            property: u32,
        },
        /// Stores input 2 into the writable own data property that the string or
        /// symbol input 1 names on the object in input 0 (or adds it), where
        /// keyed property lookup cache `cache` of executable `executable` or the
        /// VM's keyed store cache has it, as a `Repr::Bool` telling whether it
        /// did.
        ProbeKeyedStore {
            executable: u32,
            cache: u32,
        },
        /// Adds a property holding input 2 to the object in input 0 where
        /// property lookup cache `cache` of executable `executable` has the
        /// addition for its shape and the constructor in input 1, like the
        /// interpreter's handler of `DefineField` does, as a `Repr::Bool`
        /// telling whether it did.
        ProbeFieldDefinition {
            executable: u32,
            cache: u32,
        },
        /// The global variable that global variable cache `cache` of the
        /// executable in input 1 is for, like the interpreter's `GetGlobal`
        /// handler finds it with the realm in input 0 (both `Repr::Pointer`
        /// frame fields): a data property of the
        /// global object of the cached shape, or an initialized binding of the
        /// global declarative environment, while the environment has the cached
        /// serial number. The empty value where the cache does not apply.
        ProbeGlobalCache {
            cache: u32,
        },
        /// Stores input 0 into the global variable that global variable cache
        /// `cache` of the executable in input 2 is for, with the realm in input
        /// 1 (both `Repr::Pointer` frame fields), like the interpreter's
        /// `SetGlobal` handler: a writable data
        /// property or an initialized mutable binding. A `Repr::Bool` telling
        /// whether it did.
        ProbeGlobalStore {
            cache: u32,
        },
        /// Whether the object in input 0 has the property that the key in input
        /// 1 names under `test`, as a tagged boolean, where
        /// the VM can tell without running code (from its keyed lookup cache,
        /// the elements, or the runtime's lookup of objects whose lookups run no
        /// code). Own property probes can also test primitive receivers. The
        /// empty value otherwise.
        /// Like `ProbeKeyedCache`, it may have a for-in loop's property
        /// iterator cache address and index as inputs 2 and 3, which tell for own
        /// properties of objects of the cache's shape.
        ProbeHasProperty {
            test: PropertyTest,
            /// The inline storage word of a constant short string key, or zero.
            short_name: u64,
        },
    }
}

/// What `Op::Float64Unary` computes. Floor, Ceil, Round, Trunc, Sign, Fround
/// and F16round are those of `Math`: Round rounds halves up, zeros keep the
/// sign of the input, Sign is -1 or 1 but for NaN and the zeros, which are
/// their own sign, Fround rounds to the nearest float, and F16round to the
/// nearest half, ties to even.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Float64UnaryOp {
    Abs,
    Negate,
    Floor,
    Ceil,
    Round,
    Trunc,
    Sign,
    Fround,
    F16round,
    Sqrt,
}

impl Float64UnaryOp {
    pub fn name(self) -> &'static str {
        match self {
            Float64UnaryOp::Abs => "Abs",
            Float64UnaryOp::Negate => "Negate",
            Float64UnaryOp::Floor => "Floor",
            Float64UnaryOp::Ceil => "Ceil",
            Float64UnaryOp::Round => "Round",
            Float64UnaryOp::Trunc => "Trunc",
            Float64UnaryOp::Sign => "Sign",
            Float64UnaryOp::Fround => "Fround",
            Float64UnaryOp::F16round => "F16round",
            Float64UnaryOp::Sqrt => "Sqrt",
        }
    }
}

/// Defines `Float64Function` with a row per function: the variant, how many
/// numbers it takes and, for the `Math` functions that compiled code calls
/// it for, the builtin.
macro_rules! float64_functions {
    ($($(#[$attribute:meta])* $variant:ident $(($inner:ident))?: $arguments:literal $(for $builtin:ident)?;)*) => {
        /// What `Op::CallFloat64Function` computes: the `Math` function of that
        /// name, of numbers, or the result of a `Date` builtin.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Float64Function {
            $($(#[$attribute])* $variant $(($inner))?,)*
        }

        impl Float64Function {
            /// How many numbers the function takes.
            pub const fn argument_count(self) -> usize {
                match self {
                    $(Float64Function::$variant { .. } => $arguments,)*
                }
            }

            /// The function the builder calls for `builtin`, a function of `Math`.
            pub fn of_math_builtin(builtin: Builtin) -> Option<Float64Function> {
                match builtin {
                    $($(Builtin::$builtin => Some(Float64Function::$variant),)?)*
                    _ => None,
                }
            }

            pub fn name(self) -> &'static str {
                if let Float64Function::DateGetter(getter) = self {
                    return getter.name();
                }
                match self {
                    $(Float64Function::$variant { .. } => stringify!($variant),)*
                }
            }
        }
    };
}

float64_functions! {
    Exp: 1 for MathExp;
    Log: 1 for MathLog;
    Sin: 1 for MathSin;
    Cos: 1 for MathCos;
    Tan: 1 for MathTan;
    Pow: 2 for MathPow;
    Acos: 1 for MathAcos;
    Acosh: 1 for MathAcosh;
    Asin: 1 for MathAsin;
    Asinh: 1 for MathAsinh;
    Atan: 1 for MathAtan;
    Atanh: 1 for MathAtanh;
    Atan2: 2 for MathAtan2;
    /// `Math.hypot` of two, three or four numbers.
    Hypot2: 2;
    Hypot3: 3;
    Hypot4: 4;
    Cbrt: 1 for MathCbrt;
    Cosh: 1 for MathCosh;
    Expm1: 1 for MathExpm1;
    Log1p: 1 for MathLog1p;
    Log10: 1 for MathLog10;
    Log2: 1 for MathLog2;
    Sinh: 1 for MathSinh;
    Tanh: 1 for MathTanh;
    /// `Math.random`, which takes no number and draws a new one each time,
    /// from the generator of the realm of the `Math.random` function whose
    /// address is in input 0.
    Random: 0 for MathRandom;
    /// `Date.now()`, which takes no number and reads the system clock.
    DateNow: 0;
    /// A getter of `Date.prototype` of the time value of a Date object.
    DateGetter(DateGetter): 1;
    /// TimeClip of a number: the time value `new Date(number)` and
    /// `Date.prototype.setTime` make of it.
    TimeClip: 1;
}

/// Defines `DateGetter` with a row per getter: the variant and its name.
macro_rules! date_getters {
    ($($(#[$attribute:meta])* $variant:ident: $name:literal;)*) => {
        /// The getters of `Date.prototype` that compute a number from the time value
        /// of a Date object, with the same function as the builtin does. The local
        /// ones (all but the UTC ones) depend on the system time zone too.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum DateGetter {
            $($(#[$attribute])* $variant,)*
        }

        impl DateGetter {
            pub fn name(self) -> &'static str {
                match self {
                    $(DateGetter::$variant => $name,)*
                }
            }
        }
    };
}

date_getters! {
    Date: "DateGetDate";
    Day: "DateGetDay";
    FullYear: "DateGetFullYear";
    /// `getYear` of Annex B: the local year minus 1900.
    Year: "DateGetYear";
    Hours: "DateGetHours";
    Milliseconds: "DateGetMilliseconds";
    Minutes: "DateGetMinutes";
    Month: "DateGetMonth";
    Seconds: "DateGetSeconds";
    TimezoneOffset: "DateGetTimezoneOffset";
    UtcDate: "DateGetUTCDate";
    UtcDay: "DateGetUTCDay";
    UtcFullYear: "DateGetUTCFullYear";
    UtcHours: "DateGetUTCHours";
    UtcMilliseconds: "DateGetUTCMilliseconds";
    UtcMinutes: "DateGetUTCMinutes";
    UtcMonth: "DateGetUTCMonth";
    UtcSeconds: "DateGetUTCSeconds";
}

impl DateGetter {
    /// Whether the result depends on the system time zone.
    pub fn is_local(self) -> bool {
        !matches!(
            self,
            DateGetter::UtcDate
                | DateGetter::UtcDay
                | DateGetter::UtcFullYear
                | DateGetter::UtcHours
                | DateGetter::UtcMilliseconds
                | DateGetter::UtcMinutes
                | DateGetter::UtcMonth
                | DateGetter::UtcSeconds
        )
    }
}

impl<'z> Op<'z> {
    /// The blocks a control node can continue at.
    #[inline]
    pub fn successors(&self) -> Successors<'z> {
        let inline = |blocks: &[BlockId]| {
            let mut inline = [BlockId(0); 2];
            inline[..blocks.len()].copy_from_slice(blocks);
            Successors::Inline {
                blocks: inline,
                count: blocks.len() as u8,
            }
        };
        match self {
            Op::Jump { target } => inline(&[*target]),
            Op::Branch { if_true, if_false, .. } | Op::BranchOnPc { if_true, if_false, .. } => {
                inline(&[*if_true, *if_false])
            }
            Op::ShapeSwitch { targets, .. } | Op::Int32Switch { targets, .. } => Successors::Cases(targets),
            _ => inline(&[]),
        }
    }

    /// Calls `visit` with each block a control node can continue at, in the order of `successors()`.
    #[inline]
    pub fn for_each_successor(&self, mut visit: impl FnMut(BlockId)) {
        match self {
            Op::Jump { target } => visit(*target),
            Op::Branch { if_true, if_false, .. } | Op::BranchOnPc { if_true, if_false, .. } => {
                visit(*if_true);
                visit(*if_false);
            }
            Op::ShapeSwitch { targets, .. } | Op::Int32Switch { targets, .. } => {
                for block in *targets {
                    visit(*block);
                }
            }
            _ => {}
        }
    }

    /// Makes a control node continue at `map(block)` where it continued at `block`. A switch that changes gets
    /// its new list of blocks from `zone`.
    fn map_successors(&mut self, zone: &'z Zone, map: impl Fn(BlockId) -> BlockId) {
        match self {
            Op::Jump { target } => *target = map(*target),
            Op::Branch { if_true, if_false, .. } | Op::BranchOnPc { if_true, if_false, .. } => {
                *if_true = map(*if_true);
                *if_false = map(*if_false);
            }
            Op::ShapeSwitch { targets, .. } | Op::Int32Switch { targets, .. }
                if targets.iter().any(|block| map(*block) != *block) =>
            {
                *targets = zone.alloc_slice_from_iter(targets.iter().map(|block| map(*block)));
            }
            _ => {}
        }
    }
}

/// The blocks a control node can continue at (see `Op::successors()`):
/// those of jumps and branches inline, and the cases of switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Successors<'z> {
    Inline { blocks: [BlockId; 2], count: u8 },
    Cases(&'z [BlockId]),
}

impl core::ops::Deref for Successors<'_> {
    type Target = [BlockId];

    fn deref(&self) -> &[BlockId] {
        match self {
            Successors::Inline { blocks, count } => &blocks[..usize::from(*count)],
            Successors::Cases(blocks) => blocks,
        }
    }
}

impl<'z> IntoIterator for Successors<'z> {
    type Item = BlockId;
    type IntoIter = SuccessorsIntoIter<'z>;

    fn into_iter(self) -> SuccessorsIntoIter<'z> {
        SuccessorsIntoIter {
            successors: self,
            next: 0,
        }
    }
}

pub struct SuccessorsIntoIter<'z> {
    successors: Successors<'z>,
    next: usize,
}

impl Iterator for SuccessorsIntoIter<'_> {
    type Item = BlockId;

    fn next(&mut self) -> Option<BlockId> {
        let block = self.successors.get(self.next).copied()?;
        self.next += 1;
        Some(block)
    }
}

#[derive(Debug, Clone)]
pub struct Node<'z> {
    pub op: Op<'z>,
    pub inputs: ZoneVec<'z, NodeId>,
    /// The representation of the value this node produces, if it produces one.
    pub repr: Option<Repr>,
    /// The interpreter state to rebuild if this node exits.
    pub frame_state: Option<FrameStateId>,
}

impl<'z> Node<'z> {
    /// Whether this node can only produce an object or null.
    pub fn is_object_or_null(&self) -> bool {
        match self.op {
            Op::CheckObject | Op::CheckObjectOrNull | Op::Constant(value::NULL) => true,
            Op::LoadDirectGetter { descriptor, .. } => descriptor.field.kind.is_wrapper(),
            _ => false,
        }
    }

    /// A node without a frame state.
    pub fn new(op: Op<'z>, inputs: ZoneVec<'z, NodeId>, repr: Option<Repr>) -> Self {
        Self {
            op,
            inputs,
            repr,
            frame_state: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Block<'z> {
    pub predecessors: ZoneVec<'z, BlockId>,
    pub phis: ZoneVec<'z, NodeId>,
    pub body: ZoneVec<'z, NodeId>,
    /// The control node ending this block. Every finished block has one.
    pub control: Option<NodeId>,
    /// The bytecode offset of the first instruction, for blocks that start a
    /// bytecode basic block. Blocks the builder adds on control flow edges
    /// have none.
    pub bytecode_start: Option<u32>,
    pub is_loop_header: bool,
    /// Code that rarely runs, like the slow path of an instruction: code
    /// generation puts cold blocks after all other blocks, and the register
    /// allocator keeps the other blocks' values where they are on the
    /// edges into and out of them.
    pub is_cold: bool,
    /// For merges and loop headers of the compiled function that start a
    /// bytecode block, the frame state at their start, which checks of the
    /// values entering them exit with (see `edit::frame_state_entering()`).
    /// Passes forget it once frame states are final.
    pub start_frame_state: Option<FrameStateId>,
}

impl<'z> Block<'z> {
    /// A block with no nodes and no predecessors, whose lists are in `zone`.
    pub fn new_in(zone: &'z Zone) -> Self {
        Self {
            predecessors: ZoneVec::new_in(zone),
            phis: ZoneVec::new_in(zone),
            body: ZoneVec::new_in(zone),
            control: None,
            bytecode_start: None,
            is_loop_header: false,
            is_cold: false,
            start_frame_state: None,
        }
    }

    /// The block's nodes, in order: its phis, its body and its control node.
    pub fn nodes(&self) -> impl DoubleEndedIterator<Item = NodeId> + '_ {
        self.phis.iter().chain(&self.body).chain(&self.control).copied()
    }
}

/// The interpreter state of a frame at a point where compiled code may exit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameState<'z> {
    /// Index into `Snapshot::executables`.
    pub executable: u32,
    pub pc: u32,
    pub mode: ResumeMode,
    /// The SSA value of every live frame slot (a flat operand index) whose
    /// frame memory does not already hold it, in slot order. Frames of
    /// inlined calls have no memory, so they list every live slot.
    pub values: ZoneVec<'z, (u32, NodeId)>,
    /// The live frame slots whose value frame memory holds: the compiled
    /// function's slots that are in sync, and the slots a slow path in an
    /// inlined callee wrote into the frames pushed for it. With `values`,
    /// every live slot is listed once. The destination of a `ResumeAfter`
    /// frame state is listed with the value it had before the instruction:
    /// where the instruction did not continue (it threw, or its callee runs
    /// in the interpreter and writes it when it returns), that is what the
    /// frame needs. Exits after the instruction keep what it wrote.
    ///
    /// In code compiled for a debugger, the slots that an instruction
    /// writes back to the frame when it throws are in `values` as well,
    /// with the values they have while it runs, which only the debugger
    /// reads (see `SiteKind::Suspended`).
    pub in_frame: ZoneVec<'z, u32>,
    /// For frames of inlined calls, the frame state of the caller: resuming
    /// after its `Call` instruction, with the call's result in `dst`.
    pub parent: Option<FrameStateId>,
    /// For a caller at an inlined call that passes the callee other
    /// arguments than its `Call` instruction's (a call forwarded through
    /// `Function.prototype.apply` or `call`, or a bound function): how many.
    pub passed_argument_count: Option<u32>,
    /// The argument slots whose values code that calls in the frame run can
    /// read through the legacy `arguments` of the frame's function. Only
    /// frames of inlined calls of functions that are not strict have them.
    pub legacy_arguments: core::ops::Range<u32>,
}

/// The memory of all the lists of a graph is in one zone (see `ak::Zone`): a graph makes no block of the heap, and
/// all of it goes away when its zone is reset.
#[derive(Debug)]
pub struct Graph<'z> {
    /// Where the lists of the graph are, and where its nodes, blocks and frame states get their lists.
    pub zone: &'z Zone,
    /// Every node the graph ever had: passes remove nodes from blocks, never from here.
    pub nodes: ZoneVec<'z, Node<'z>>,
    /// The constant node of each value and representation. Like the nodes themselves,
    /// these stay in the graph from the builder through all the passes.
    pub(crate) constants: ZoneMap<'z, (u64, Repr), NodeId>,
    /// Only escape analysis adds virtual objects. Until then frame state walks need no second
    /// pass to find their properties.
    pub has_virtual_objects: bool,
    /// Whether a constant standing in for an arguments object has been added to the graph.
    pub has_virtual_arguments: bool,
    /// Stress exits can take a node's exit before running its check.
    pub stress_exits: bool,
    /// See `CompileOptions::is_debuggable`.
    pub is_debuggable: bool,
    /// Blocks in linear order. Block 0 is the entry, and every block comes
    /// after all its predecessors except those reaching it over a loop back
    /// edge, and cold ones once the passes moved cold blocks last.
    pub blocks: ZoneVec<'z, Block<'z>>,
    pub frame_states: ZoneVec<'z, FrameState<'z>>,
    /// Cells the graph compares against or reads from (shapes, prototype
    /// holders, validity cells, inlined functions). The code is only valid
    /// while they live.
    pub embedded_cells: ZoneVec<'z, CellId>,
    /// What the code assumes keeps holding where it has `Op::AssumeValid`
    /// nodes (see `Dependency`).
    pub dependencies: ZoneVec<'z, crate::code::Dependency>,
    /// The shapes from the snapshot that were stable, which check
    /// elimination may make the code depend on.
    pub stable_shapes: ZoneVec<'z, CellId>,
    /// The bits of a value that say where its cell is, and what they are relative to (see `cell_address_of()`).
    pub heap_region_offset_mask: u64,
    pub heap_region_base: u64,
    /// The embedded objects that are plain objects.
    pub plain_object_constants: ZoneVec<'z, u64>,
    /// Immutable properties of embedded typed arrays. Their fixed lengths
    /// require a valid cached storage offset before each access.
    pub typed_array_constants: ZoneVec<'z, (u64, crate::snapshot::TypedArraySnapshot)>,
    /// The targets of `Op::CallDirect` nodes.
    pub direct_call_targets: ZoneVec<'z, crate::snapshot::DirectCallTarget>,
    /// The targets of `Op::CallNative` nodes.
    pub native_call_targets: ZoneVec<'z, crate::snapshot::NativeCallTarget>,
    /// What generic calls may assume of their callees (see `GenericCall`).
    pub generic_calls: ZoneVec<'z, GenericCall>,
    /// The most bytes of interpreter stack that materializing the frames of
    /// inlined calls, and the frames of direct and native calls on top of
    /// them, take at once. Compiled code checks at entry that they fit.
    pub materialized_frame_bytes: u64,
    /// On-stack replacement entries: blocks without predecessors where code
    /// already running in the interpreter enters compiled code, with the pc
    /// each one starts at: a loop back edge, the continuation of a generator,
    /// or the instruction after the `Catch` of an exception handler. The frame
    /// holds every value.
    pub osr_entries: ZoneVec<'z, (u32, BlockId)>,
    /// The pcs of the loop back edges in the loops of the on-stack
    /// replacement entries (including those of the entries), from where a
    /// frame running in the interpreter reaches an entry.
    pub osr_loop_back_edges: ZoneVec<'z, u32>,
    /// The pcs of the loop back edges in the loops around the loops of the
    /// on-stack replacement entries, from where a frame running in the
    /// interpreter may reach an entry on a later iteration.
    pub osr_outer_loop_back_edges: ZoneVec<'z, u32>,
    /// The pcs of the `Catch` of the exception handlers that got no catch
    /// entry because they never caught an exception before the compile (see
    /// `builder::osr`). A compile after they caught gives them one.
    pub uncaught_handlers: ZoneVec<'z, u32>,
    /// The register-saving `CallSlowPath` nodes that may run before the
    /// frame is initialized, and so initialize it first if it is not.
    pub slow_paths_initializing_frame: ZoneVec<'z, NodeId>,
    /// Where exits of each executable were taken before, as (executable,
    /// pc, kind), for passes that must not repeat a failed speculation.
    pub exit_sites: ZoneVec<'z, (u32, u32, ExitKind)>,
    /// The nodes that loop invariant code motion moved out of blocks that not
    /// every iteration of their loop runs, which exit with
    /// `ExitKind::Hoisted` instead of their own kind of exit.
    pub speculatively_hoisted: ZoneVec<'z, NodeId>,
    /// The slots of the compiled function's arguments, which always hold values, never the empty value.
    pub argument_slots: core::ops::Range<u32>,
    /// The argument slots of the compiled function that its legacy
    /// `arguments` shows. Empty for functions without legacy `arguments`.
    pub legacy_arguments: core::ops::Range<u32>,
    /// The `AssumeLegacyArgumentsUnread` nodes, each with the nodes of its
    /// instruction that run code.
    pub legacy_arguments_guards: ZoneVec<'z, (NodeId, ZoneVec<'z, NodeId>)>,
    /// The slots of the compiled function (as operands) whose frame memory holds the value the function started with
    /// wherever its code runs: the arguments and the `this` value register, unless an instruction writes them. Nothing
    /// stores to them (the verifier enforces this), so the register allocator reloads what was loaded from them from
    /// there (see `regalloc::frame_home()`).
    pub unwritten_slots: ak::ZoneBitSet<'z>,
    /// The nodes whose input 0 is a value that a refinement knew to be an object, once `edit::remove_refinements()`
    /// made it an unrefined value.
    pub object_inputs: ak::ZoneBitSet<'z>,
}

impl<'z> Graph<'z> {
    /// A graph with nothing in it, whose lists are in `zone`, with room for what most graphs of functions with
    /// `bytecode_size` bytes of bytecode have.
    // OPTIMIZATION: A list that grows in a zone leaves its old memory behind. Room that is not used takes no memory, as
    //               a page becomes real when it is first written, so the estimates are on the large side. A graph of
    //               very much bytecode grows its lists past these.
    pub fn with_capacity_for(bytecode_size: usize, zone: &'z Zone) -> Self {
        let bytecode_size = bytecode_size.min(64 * 1024);
        Self {
            nodes: ZoneVec::with_capacity_in(bytecode_size + 32, zone),
            blocks: ZoneVec::with_capacity_in(bytecode_size / 4 + 8, zone),
            frame_states: ZoneVec::with_capacity_in(bytecode_size / 8 + 8, zone),
            ..Self::new_in(zone)
        }
    }

    /// A graph with nothing in it, whose lists are in `zone`.
    pub fn new_in(zone: &'z Zone) -> Self {
        Self {
            zone,
            nodes: ZoneVec::new_in(zone),
            constants: ZoneMap::new_in(zone),
            has_virtual_objects: false,
            has_virtual_arguments: false,
            stress_exits: false,
            is_debuggable: false,
            blocks: ZoneVec::new_in(zone),
            frame_states: ZoneVec::new_in(zone),
            embedded_cells: ZoneVec::new_in(zone),
            dependencies: ZoneVec::new_in(zone),
            stable_shapes: ZoneVec::new_in(zone),
            heap_region_offset_mask: 0,
            heap_region_base: 0,
            plain_object_constants: ZoneVec::new_in(zone),
            typed_array_constants: ZoneVec::new_in(zone),
            direct_call_targets: ZoneVec::new_in(zone),
            native_call_targets: ZoneVec::new_in(zone),
            generic_calls: ZoneVec::new_in(zone),
            materialized_frame_bytes: 0,
            osr_entries: ZoneVec::new_in(zone),
            osr_loop_back_edges: ZoneVec::new_in(zone),
            osr_outer_loop_back_edges: ZoneVec::new_in(zone),
            uncaught_handlers: ZoneVec::new_in(zone),
            slow_paths_initializing_frame: ZoneVec::new_in(zone),
            exit_sites: ZoneVec::new_in(zone),
            speculatively_hoisted: ZoneVec::new_in(zone),
            argument_slots: 0..0,
            legacy_arguments: 0..0,
            legacy_arguments_guards: ZoneVec::new_in(zone),
            unwritten_slots: ak::ZoneBitSet::new_in(0, zone),
            object_inputs: ak::ZoneBitSet::new_in(0, zone),
        }
    }

    /// A copy of the graph, whose lists are in `zone`.
    pub fn clone_in<'c>(&self, zone: &'c Zone) -> Graph<'c>
    where
        'z: 'c,
    {
        let Graph {
            zone: _,
            nodes,
            constants,
            has_virtual_objects,
            has_virtual_arguments,
            stress_exits,
            is_debuggable,
            blocks,
            frame_states,
            embedded_cells,
            dependencies,
            stable_shapes,
            heap_region_offset_mask,
            heap_region_base,
            plain_object_constants,
            typed_array_constants,
            direct_call_targets,
            native_call_targets,
            generic_calls,
            materialized_frame_bytes,
            osr_entries,
            osr_loop_back_edges,
            osr_outer_loop_back_edges,
            uncaught_handlers,
            slow_paths_initializing_frame,
            exit_sites,
            speculatively_hoisted,
            argument_slots,
            legacy_arguments,
            legacy_arguments_guards,
            unwritten_slots,
            object_inputs,
        } = self;
        let list = |values: &[NodeId]| ZoneVec::from_slice_in(values, zone);
        let mut unwritten = ak::ZoneBitSet::new_in(unwritten_slots.capacity(), zone);
        unwritten.union_with(unwritten_slots);
        let mut objects = ak::ZoneBitSet::new_in(object_inputs.capacity(), zone);
        objects.union_with(object_inputs);
        Graph {
            zone,
            constants: ZoneMap::from_iter_in(constants.iter().map(|(&key, &id)| (key, id)), zone),
            has_virtual_objects: *has_virtual_objects,
            has_virtual_arguments: *has_virtual_arguments,
            stress_exits: *stress_exits,
            is_debuggable: *is_debuggable,
            nodes: ZoneVec::from_iter_in(
                nodes.iter().map(|node| Node {
                    op: node.op.clone(),
                    inputs: list(&node.inputs),
                    repr: node.repr,
                    frame_state: node.frame_state,
                }),
                zone,
            ),
            blocks: ZoneVec::from_iter_in(
                blocks.iter().map(|block| Block {
                    predecessors: ZoneVec::from_slice_in(&block.predecessors, zone),
                    phis: list(&block.phis),
                    body: list(&block.body),
                    control: block.control,
                    bytecode_start: block.bytecode_start,
                    is_loop_header: block.is_loop_header,
                    is_cold: block.is_cold,
                    start_frame_state: block.start_frame_state,
                }),
                zone,
            ),
            frame_states: ZoneVec::from_iter_in(
                frame_states.iter().map(|frame_state| FrameState {
                    executable: frame_state.executable,
                    pc: frame_state.pc,
                    mode: frame_state.mode,
                    values: ZoneVec::from_slice_in(&frame_state.values, zone),
                    in_frame: ZoneVec::from_slice_in(&frame_state.in_frame, zone),
                    parent: frame_state.parent,
                    passed_argument_count: frame_state.passed_argument_count,
                    legacy_arguments: frame_state.legacy_arguments.clone(),
                }),
                zone,
            ),
            embedded_cells: ZoneVec::from_slice_in(embedded_cells, zone),
            dependencies: ZoneVec::from_slice_in(dependencies, zone),
            stable_shapes: ZoneVec::from_slice_in(stable_shapes, zone),
            heap_region_offset_mask: *heap_region_offset_mask,
            heap_region_base: *heap_region_base,
            plain_object_constants: ZoneVec::from_slice_in(plain_object_constants, zone),
            typed_array_constants: ZoneVec::from_slice_in(typed_array_constants, zone),
            direct_call_targets: ZoneVec::from_slice_in(direct_call_targets, zone),
            native_call_targets: ZoneVec::from_slice_in(native_call_targets, zone),
            generic_calls: ZoneVec::from_slice_in(generic_calls, zone),
            materialized_frame_bytes: *materialized_frame_bytes,
            osr_entries: ZoneVec::from_slice_in(osr_entries, zone),
            osr_loop_back_edges: ZoneVec::from_slice_in(osr_loop_back_edges, zone),
            osr_outer_loop_back_edges: ZoneVec::from_slice_in(osr_outer_loop_back_edges, zone),
            uncaught_handlers: ZoneVec::from_slice_in(uncaught_handlers, zone),
            slow_paths_initializing_frame: list(slow_paths_initializing_frame),
            exit_sites: ZoneVec::from_slice_in(exit_sites, zone),
            speculatively_hoisted: list(speculatively_hoisted),
            argument_slots: argument_slots.clone(),
            legacy_arguments: legacy_arguments.clone(),
            legacy_arguments_guards: ZoneVec::from_iter_in(
                legacy_arguments_guards
                    .iter()
                    .map(|(guard, nodes)| (*guard, list(nodes))),
                zone,
            ),
            unwritten_slots: unwritten,
            object_inputs: objects,
        }
    }

    /// A list of `values` in the memory of the graph.
    pub fn list<T: Clone>(&self, values: &[T]) -> ZoneVec<'z, T> {
        ZoneVec::from_slice_in(values, self.zone)
    }

    /// A block with no nodes and no predecessors, whose lists are in the memory of the graph.
    pub fn new_block(&self) -> Block<'z> {
        Block::new_in(self.zone)
    }

    /// Adds a node with `inputs` and no frame state.
    pub fn add(&mut self, op: Op<'z>, inputs: &[NodeId], repr: Option<Repr>) -> NodeId {
        let inputs = self.list(inputs);
        self.add_node(Node::new(op, inputs, repr))
    }

    /// The tagged constant node with `bits`, adding it if it is new.
    pub fn constant(&mut self, bits: u64) -> NodeId {
        self.typed_constant(bits, Repr::Tagged)
    }

    /// The constant node with `bits` in representation `repr`, adding it if it is new.
    pub fn typed_constant(&mut self, bits: u64, repr: Repr) -> NodeId {
        if let Some(&node) = self.constants.get(&(bits, repr)) {
            return node;
        }
        self.add(Op::Constant(bits), &[], Some(repr))
    }

    /// The address of the cell that the value with `bits` holds.
    pub fn cell_address_of(&self, bits: u64) -> u64 {
        self.heap_region_base + (bits & self.heap_region_offset_mask)
    }

    /// Records that the code relies on `dependency`, which makes the
    /// runtime discard the code once it no longer holds.
    pub fn depend_on(&mut self, dependency: crate::code::Dependency) {
        if !self.dependencies.contains(&dependency) {
            self.dependencies.push(dependency);
        }
    }

    pub fn node(&self, id: NodeId) -> &Node<'z> {
        &self.nodes[id.index()]
    }

    /// Whether `node` never is the empty value, which it or a value it refines tells alone: never of a phi, whose
    /// inputs may not be complete while the graph is built.
    pub fn is_never_empty(&self, mut node: NodeId) -> bool {
        loop {
            let data = self.node(node);
            if data.op.never_empty() || data.repr.is_some_and(|repr| repr != Repr::Tagged) {
                return true;
            }
            match data.op {
                Op::Constant(bits) => return bits != value::EMPTY,
                Op::LoadSlot { slot } => return self.argument_slots.contains(&slot),
                // NB: The slow path of a value that is empty is on the other edge of such a branch.
                Op::Refine {
                    condition: BranchCondition::TaggedEquals { equal },
                    holds,
                } if equal != holds && self.constant_value(data.inputs[1]) == Some(value::EMPTY) => return true,
                _ => {}
            }
            let Some(index) = data.op.refined_input() else {
                return false;
            };
            node = data.inputs[index];
        }
    }

    /// Whether `node` never is the empty value, in a graph that is built: also of phis none of whose inputs is.
    pub fn is_known_non_empty(&self, node: NodeId, work: &Zone) -> bool {
        let mut pending = ZoneVec::new_in(work);
        // NB: Only phis lead to other nodes, so only they are kept in `seen`.
        let mut seen = ZoneVec::new_in(work);
        let mut next = Some(node);
        while let Some(node) = next.take().or_else(|| pending.pop()) {
            if self.is_never_empty(node) {
                continue;
            }
            let node = self.unrefined(node);
            if self.node(node).op != Op::Phi {
                return false;
            }
            if !seen.contains(&node) {
                seen.push(node);
                pending.extend(self.node(node).inputs.iter().copied());
            }
        }
        true
    }

    pub fn block(&self, id: BlockId) -> &Block<'z> {
        &self.blocks[id.index()]
    }

    pub fn frame_state(&self, id: FrameStateId) -> &FrameState<'z> {
        &self.frame_states[id.index()]
    }

    /// A frame state and its callers' frame states, innermost first.
    pub fn frame_state_chain(&self, id: FrameStateId) -> impl Iterator<Item = FrameStateId> + Clone + '_ {
        core::iter::successors(Some(id), |id| self.frame_state(*id).parent)
    }

    /// The values that code `node` runs may read through the legacy
    /// `arguments` of the frames of its frame state chain for which
    /// `frames` holds.
    pub fn legacy_argument_values_read_by(
        &self,
        node: NodeId,
        frames: impl Fn(&FrameState<'z>) -> bool,
    ) -> impl Iterator<Item = NodeId> {
        let data = self.node(node);
        let frame_state = data.frame_state.filter(|_| data.op.properties().runs_code);
        frame_state
            .into_iter()
            .flat_map(|frame_state| self.frame_state_chain(frame_state))
            .map(|id| self.frame_state(id))
            .filter(move |frame_state| frames(frame_state))
            .flat_map(|frame_state| {
                frame_state
                    .values
                    .iter()
                    .filter(|(slot, _)| frame_state.legacy_arguments.contains(slot))
                    .map(|(_, value)| *value)
            })
    }

    /// Whether code that `node` runs may read objects the code never
    /// allocated through the legacy `arguments` of the frames of its frame
    /// state chain, which the runtime then creates from the values of the
    /// node's site (see `Op::AssumeLegacyArgumentsUnread`).
    pub fn defers_legacy_argument_objects(&self, node: NodeId) -> bool {
        self.legacy_argument_values_read_by(node, |_| true)
            .any(|value| matches!(self.node(value).op, Op::VirtualObject { .. }))
    }

    /// The values of every frame of a frame state chain, innermost frame first.
    ///
    /// They are followed by the properties of the virtual objects among them
    /// (see `virtual_objects()`), in order, with the slot
    /// `VIRTUAL_OBJECT_PROPERTY`: exits need those values too.
    ///
    /// The list of the virtual objects goes in `work`, if the chain has any.
    pub fn frame_state_values<'a>(
        &'a self,
        id: FrameStateId,
        work: &'a Zone,
    ) -> impl Iterator<Item = (u32, NodeId)> + 'a {
        self.chain_values(id)
            .chain(self.virtual_objects(id, work).into_iter().flat_map(|object| {
                self.node(object)
                    .inputs
                    .iter()
                    .map(|property| (VIRTUAL_OBJECT_PROPERTY, *property))
            }))
    }

    /// The virtual objects the values of a frame state chain refer to,
    /// directly or through other virtual objects, each once, in the order
    /// they are first referred to.
    pub fn virtual_objects<'w>(&self, id: FrameStateId, work: &'w Zone) -> ZoneVec<'w, NodeId> {
        let is_virtual_object = |value: NodeId| matches!(self.node(value).op, Op::VirtualObject { .. });
        let mut objects = ZoneVec::new_in(work);
        // NB: Most frame states refer to no virtual object.
        if !self.has_virtual_objects || !self.chain_values(id).any(|(_, value)| is_virtual_object(value)) {
            return objects;
        }
        let mut pending = ZoneVec::new_in(work);
        for (_, value) in self.chain_values(id) {
            pending.push(value);
            while let Some(value) = pending.pop() {
                if !is_virtual_object(value) || objects.contains(&value) {
                    continue;
                }
                objects.push(value);
                pending.extend(self.node(value).inputs.iter().rev().copied());
            }
        }
        objects
    }

    fn chain_values(&self, id: FrameStateId) -> impl Iterator<Item = (u32, NodeId)> + '_ {
        self.frame_state_chain(id)
            .flat_map(|id| self.frame_state(id).values.iter().copied())
    }

    /// The blocks code starts at: block 0, and the on-stack replacement
    /// entries.
    pub fn entries(&self) -> impl Iterator<Item = BlockId> + '_ {
        core::iter::once(BlockId(0)).chain(self.osr_entries.iter().map(|(_, entry)| *entry))
    }

    /// The control node ending `block`, which every block has once built.
    #[inline]
    pub fn control_id(&self, block: BlockId) -> NodeId {
        self.block(block).control.expect("finished blocks have a control node")
    }

    #[inline]
    pub fn control(&self, block: BlockId) -> &Node<'z> {
        self.node(self.control_id(block))
    }

    #[inline]
    pub fn successors(&self, block: BlockId) -> Successors<'z> {
        self.control(block).op.successors()
    }

    pub fn add_node(&mut self, node: Node<'z>) -> NodeId {
        let id = NodeId::from_index(self.nodes.len());
        match node.op {
            Op::VirtualObject { .. } => self.has_virtual_objects = true,
            Op::Constant(bits) => {
                self.has_virtual_arguments |= value::virtual_arguments_kind(bits).is_some();
                if let Some(repr) = node.repr {
                    self.constants.insert((bits, repr), id);
                }
            }
            _ => {}
        }
        self.nodes.push(node);
        id
    }

    pub fn add_block(&mut self, block: Block<'z>) -> BlockId {
        let id = BlockId::from_index(self.blocks.len());
        self.blocks.push(block);
        id
    }

    pub fn add_frame_state(&mut self, frame_state: FrameState<'z>) -> FrameStateId {
        let id = FrameStateId(u32::try_from(self.frame_states.len()).expect("frame state count fits in u32"));
        self.frame_states.push(frame_state);
        id
    }

    /// The nodes of a block in execution order: phis, body, control.
    pub fn block_nodes(&self, block: BlockId) -> impl Iterator<Item = NodeId> + '_ {
        self.block(block).nodes()
    }

    /// Makes the edges from `block` to `from` lead to `to` instead.
    pub fn replace_successor(&mut self, block: BlockId, from: BlockId, to: BlockId) {
        let control = self.blocks[block.index()]
            .control
            .expect("finished blocks have a control node");
        let zone = self.zone;
        self.nodes[control.index()]
            .op
            .map_successors(zone, |successor| if successor == from { to } else { successor });
    }

    /// Update the edges of the retained blocks and the OSR entries to refer to the new block numbers.
    fn remap_block_references(&mut self, retained: impl Iterator<Item = usize>, new_index: &[Option<BlockId>]) {
        let new_id = |block: BlockId| new_index[block.index()].expect("reordering keeps every referenced block");
        let zone = self.zone;
        for index in retained {
            let block = &mut self.blocks[index];
            for predecessor in &mut block.predecessors {
                *predecessor = new_id(*predecessor);
            }
            if let Some(control) = block.control {
                self.nodes[control.index()].op.map_successors(zone, new_id);
            }
        }
        for (_, block) in &mut self.osr_entries {
            *block = new_id(*block);
        }
    }

    /// Drops the blocks `keep` rejects without changing the order of the rest.
    /// No retained block may refer to a dropped block.
    pub fn retain_blocks(&mut self, keep: impl Fn(BlockId) -> bool, work: &Zone) {
        let mut new_index = ZoneVec::with_capacity_in(self.blocks.len(), work);
        let mut next = 0;
        self.blocks.retain(|_| {
            let retained = keep(BlockId::from_index(new_index.len()));
            new_index.push(retained.then(|| {
                let id = BlockId::from_index(next);
                next += 1;
                id
            }));
            retained
        });
        self.remap_block_references(0..self.blocks.len(), &new_index);
    }

    /// Reorders the blocks so that `order[i]` becomes block `i`. Blocks not
    /// in `order` are dropped; nothing may refer to them.
    pub fn reorder_blocks(&mut self, order: &[BlockId], work: &Zone) {
        if order.len() == self.blocks.len() && order.iter().enumerate().all(|(index, block)| block.index() == index) {
            return;
        }
        let mut new_index = ZoneVec::from_elem_in(None, self.blocks.len(), work);
        for (index, block) in order.iter().enumerate() {
            assert!(new_index[block.index()].is_none(), "blocks appear once in the order");
            new_index[block.index()] = Some(BlockId::from_index(index));
        }
        self.remap_block_references(order.iter().map(|block| block.index()), &new_index);
        // Carry only the displaced block through each cycle. The last
        // move closes the cycle or displaces a dropped block.
        for index in 0..self.blocks.len() {
            if new_index[index].is_none_or(|target| target.index() == index) {
                continue;
            }
            let mut current = index;
            let mut block = core::mem::replace(&mut self.blocks[index], Block::new_in(self.zone));
            while let Some(target) = new_index[current].take() {
                current = target.index();
                core::mem::swap(&mut self.blocks[current], &mut block);
            }
        }
        self.blocks.truncate(order.len());
    }

    /// Whether `slot` (an operand of the compiled function) is one of `unwritten_slots`.
    pub fn is_unwritten_slot(&self, slot: u32) -> bool {
        (slot as usize) < self.unwritten_slots.capacity() && self.unwritten_slots.contains(slot as usize)
    }

    /// The bits of `id` if it is a constant, or a refinement of one.
    pub fn constant_value(&self, id: NodeId) -> Option<u64> {
        match self.node(self.unrefined(id)).op {
            Op::Constant(bits) => Some(bits),
            _ => None,
        }
    }

    /// The tag that the tagged value `id` has whenever the code runs, if its node alone tells.
    pub fn known_tag(&self, id: NodeId) -> Option<u16> {
        let node = self.node(self.unrefined(id));
        match node.op {
            Op::Constant(bits) if node.repr == Some(Repr::Tagged) => Some(value::tag(bits)),
            Op::AllocateObject { .. } | Op::AllocateArray { .. } | Op::AllocateFunction { .. } => {
                Some(value::OBJECT_TAG)
            }
            Op::LoadPropertyIteratorKey => Some(value::STRING_TAG),
            _ => None,
        }
    }

    /// Like `known_tag()`, for the value that is input `index` of `node`, where a check that the input depended on may
    /// also tell.
    pub fn known_input_tag(&self, node: NodeId, index: usize) -> Option<u16> {
        if index == 0 && node.index() < self.object_inputs.capacity() && self.object_inputs.contains(node.index()) {
            return Some(value::OBJECT_TAG);
        }
        self.known_tag(self.node(node).inputs[index])
    }

    /// Whether `id` is a refinement of a value to one that is an object.
    pub fn is_refined_to_object(&self, mut id: NodeId) -> bool {
        while let Some(index) = self.node(id).op.refined_input() {
            let op = &self.node(id).op;
            if op.checks_object() || matches!(op, Op::CheckShape { .. }) {
                return true;
            }
            id = self.node(id).inputs[index];
        }
        false
    }

    /// The value of `id`, if it is a `Repr::Int32` constant.
    pub fn int32_constant(&self, id: NodeId) -> Option<i32> {
        let node = self.node(self.unrefined(id));
        match (&node.op, node.repr) {
            (Op::Constant(bits), Some(Repr::Int32)) => Some((*bits as u32).cast_signed()),
            _ => None,
        }
    }

    /// The comparison a block branches on and its unrefined operands.
    pub fn int32_branch(&self, block: BlockId) -> Option<Int32Branch> {
        let control = self.control(block);
        let Op::Branch {
            condition: BranchCondition::Bool,
            if_true,
            if_false,
        } = control.op
        else {
            return None;
        };
        let compare = self.node(self.unrefined(control.inputs[0]));
        let Op::Int32Compare { comparison } = compare.op else {
            return None;
        };
        Some(Int32Branch {
            comparison,
            lhs: self.unrefined(compare.inputs[0]),
            rhs: self.unrefined(compare.inputs[1]),
            if_true,
            if_false,
        })
    }

    /// By how much `next` changes the phi `phi`, if that is a constant, and
    /// whether the change exits on overflow.
    pub fn int32_step(&self, phi: NodeId, next: NodeId) -> Option<(i64, bool)> {
        let node = self.node(self.unrefined(next));
        let (op, exits_on_overflow) = match node.op {
            Op::Int32Binary { op } => (op, true),
            Op::Int32WrappingBinary { op } => (op, false),
            _ => return None,
        };
        if self.unrefined(node.inputs[0]) != phi {
            return None;
        }
        let constant = i64::from(self.int32_constant(node.inputs[1])?);
        let step = match op {
            BinaryOp::Add => constant,
            BinaryOp::Sub => -constant,
            _ => return None,
        };
        (step != 0).then_some((step, exits_on_overflow))
    }

    /// The value `id` refines, through any number of refinements (see
    /// `Op::refined_input()`), or `id` itself.
    #[inline]
    pub fn unrefined(&self, mut id: NodeId) -> NodeId {
        while let Some(index) = self.node(id).op.refined_input() {
            id = self.node(id).inputs[index];
        }
        id
    }

    /// Whether the `Repr::Int32` value `id` is never negative, whatever its inputs are.
    pub fn is_non_negative_int32(&self, id: NodeId) -> bool {
        if let Some(integer) = self.int32_constant(id) {
            return integer >= 0;
        }
        let node = self.node(self.unrefined(id));
        let is_unsigned = |element: TypedArrayElement| {
            matches!(
                element,
                TypedArrayElement::Uint8 | TypedArrayElement::Uint8Clamped | TypedArrayElement::Uint16
            )
        };
        match node.op {
            Op::LoadElementAt {
                kind: ElementsKind::TypedArray(element),
            }
            | Op::LoadDataViewValue { element } => is_unsigned(element),
            Op::Int32Binary {
                op: BinaryOp::BitwiseAnd,
            } => node
                .inputs
                .iter()
                .any(|input| self.int32_constant(*input).is_some_and(|mask| mask >= 0)),
            // NB: Shifting right as an unsigned number by at least one clears the sign bit.
            Op::Int32Binary {
                op: BinaryOp::UnsignedRightShift,
            }
            | Op::Int32WrappingBinary {
                op: BinaryOp::UnsignedRightShift,
            } => self
                .int32_constant(node.inputs[1])
                .is_some_and(|amount| amount & 31 != 0),
            Op::Int32CountLeadingZeros => true,
            _ => false,
        }
    }

    /// Whether `id` is `value`, or refines it through any number of
    /// refinements.
    pub fn refines(&self, mut id: NodeId, value: NodeId) -> bool {
        while id != value {
            let Some(index) = self.node(id).op.refined_input() else {
                return false;
            };
            id = self.node(id).inputs[index];
        }
        true
    }

    /// Whether `id` always has the value of `value`, because it refines
    /// `value` or a phi whose inputs all have that value.
    pub fn has_value_of(&self, id: NodeId, value: NodeId, work: &Zone) -> bool {
        let mut pending = ZoneVec::new_in(work);
        let mut seen = ZoneVec::new_in(work);
        let mut next = Some(id);
        while let Some(mut node) = next.take().or_else(|| pending.pop()) {
            while node != value
                && let Some(index) = self.node(node).op.refined_input()
            {
                node = self.node(node).inputs[index];
            }
            if node == value || seen.contains(&node) {
                continue;
            }
            if !matches!(self.node(node).op, Op::Phi) {
                return false;
            }
            seen.push(node);
            pending.extend(self.node(node).inputs.iter().copied());
        }
        true
    }
}

// NB: Tests make graphs and blocks with no zone at hand. They get the zone of their thread, which lives as long as
//     the thread.
#[cfg(test)]
impl Default for Graph<'static> {
    fn default() -> Self {
        Self::new_in(crate::test_zone())
    }
}

#[cfg(test)]
impl Default for Block<'static> {
    fn default() -> Self {
        Self::new_in(crate::test_zone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(graph: &mut Graph, values: Vec<(u32, NodeId)>, parent: Option<FrameStateId>) -> FrameStateId {
        graph.add_frame_state(FrameState {
            executable: 0,
            pc: 0,
            mode: ResumeMode::ResumeAt,
            values: graph.list(&values),
            in_frame: ak::ZoneVec::new_in(crate::test_zone()),
            parent,
            passed_argument_count: None,
            legacy_arguments: 0..0,
        })
    }

    #[test]
    fn retaining_blocks_renumbers_edges_and_osr_entries_in_place() {
        let mut graph = Graph::default();
        for index in 0..6 {
            graph.add_block(Block {
                bytecode_start: Some(index),
                ..Block::default()
            });
        }
        let control = graph.add(Op::Jump { target: BlockId(4) }, &[], None);
        graph.blocks[2].control = Some(control);
        graph.blocks[4].predecessors.push(BlockId(2));
        graph.osr_entries.push((2, BlockId(2)));

        let storage = graph.blocks.as_ptr();
        graph.retain_blocks(|id| id.0.is_multiple_of(2), crate::test_zone());

        assert_eq!(graph.blocks.as_ptr(), storage);
        assert_eq!(graph.blocks.len(), 3);
        for (index, block) in graph.blocks.iter().enumerate() {
            assert_eq!(block.bytecode_start, Some(index as u32 * 2));
        }
        assert_eq!(graph.blocks[1].control, Some(control));
        assert_eq!(graph.blocks[2].predecessors, [BlockId(1)]);
        assert!(matches!(graph.node(control).op, Op::Jump { target: BlockId(2) }));
        assert_eq!(graph.osr_entries, [(2, BlockId(1))]);
    }

    #[test]
    fn reordering_moves_blocks_and_remaps_edges_and_entries() {
        for order in [[2, 0, 3], [3, 2, 0], [0, 3, 2]] {
            let mut graph = Graph::default();
            for index in 0..4 {
                graph.add_block(Block {
                    bytecode_start: Some(index),
                    ..Block::default()
                });
            }
            let control = graph.add(Op::Jump { target: BlockId(2) }, &[], None);
            graph.blocks[0].control = Some(control);
            graph.blocks[2].predecessors.push(BlockId(0));
            graph.osr_entries.push((10, BlockId(3)));
            let storage = graph.blocks.as_ptr();
            let order = order.map(BlockId);
            graph.reorder_blocks(&order, crate::test_zone());
            assert_eq!(graph.blocks.as_ptr(), storage);
            assert_eq!(graph.blocks.len(), 3);
            for (index, old) in order.iter().enumerate() {
                assert_eq!(graph.blocks[index].bytecode_start, Some(old.0));
            }
            let new_id = |old| BlockId::from_index(order.iter().position(|block| *block == BlockId(old)).unwrap());
            assert_eq!(graph.blocks[new_id(2).index()].predecessors, [new_id(0)]);
            assert!(matches!(graph.node(control).op, Op::Jump { target } if target == new_id(2)));
            assert_eq!(graph.osr_entries, [(10, new_id(3))]);
        }
    }

    #[test]
    fn constants_are_shared_by_bits_and_representation_even_in_a_copy() {
        let mut graph = Graph::default();
        let zero = graph.add(Op::Constant(0), &[], Some(Repr::Int32));
        let tagged = graph.constant(0);
        assert_ne!(tagged, zero);
        assert_eq!(graph.typed_constant(0, Repr::Int32), zero);
        assert_eq!(graph.constant(0), tagged);

        let mut copy = graph.clone_in(crate::test_zone());
        assert_eq!(copy.typed_constant(0, Repr::Int32), zero);
        assert_eq!(copy.constant(0), tagged);
        copy.constant(1);
        assert_eq!(copy.nodes.len(), 3);
        assert_eq!(graph.nodes.len(), 2);
    }

    #[test]
    fn graphs_remember_virtual_arguments_constants() {
        for bits in [value::VIRTUAL_MAPPED_ARGUMENTS, value::VIRTUAL_UNMAPPED_ARGUMENTS] {
            let mut graph = Graph::default();
            graph.add(Op::Constant(value::EMPTY), &[], Some(Repr::Tagged));
            assert!(!graph.has_virtual_arguments);
            graph.add(Op::Constant(bits), &[], Some(Repr::Tagged));
            assert!(graph.has_virtual_arguments);
            assert!(graph.clone_in(crate::test_zone()).has_virtual_arguments);
        }
    }

    #[test]
    fn frame_state_values_keep_caller_and_nested_object_order() {
        let mut graph = Graph::default();
        let value = graph.add(Op::Constant(value::UNDEFINED), &[], Some(Repr::Tagged));
        let inner = graph.add(
            Op::VirtualObject {
                kind: VirtualObjectKind::Object {
                    shape: CellId::from_address(1),
                },
                allocation: NodeId(0),
            },
            &[value],
            Some(Repr::Tagged),
        );
        let outer = graph.add(
            Op::VirtualObject {
                kind: VirtualObjectKind::Object {
                    shape: CellId::from_address(2),
                },
                allocation: NodeId(1),
            },
            &[inner, value],
            Some(Repr::Tagged),
        );
        let parent = state(&mut graph, vec![(0, value), (1, inner)], None);
        let current = state(&mut graph, vec![(0, outer), (1, inner)], Some(parent));
        assert_eq!(graph.virtual_objects(current, crate::test_zone()), [outer, inner]);
        assert_eq!(
            graph
                .frame_state_values(current, crate::test_zone())
                .collect::<Vec<_>>(),
            [
                (0, outer),
                (1, inner),
                (0, value),
                (1, inner),
                (VIRTUAL_OBJECT_PROPERTY, inner),
                (VIRTUAL_OBJECT_PROPERTY, value),
                (VIRTUAL_OBJECT_PROPERTY, value),
            ]
        );
        graph.nodes[inner.index()].inputs.push(outer);
        assert_eq!(graph.virtual_objects(current, crate::test_zone()), [outer, inner]);
        assert_eq!(
            graph.frame_state_values(current, crate::test_zone()).last(),
            Some((VIRTUAL_OBJECT_PROPERTY, outer))
        );
        let empty = state(&mut graph, vec![], None);
        assert_eq!(graph.frame_state_values(empty, crate::test_zone()).count(), 0);
    }

    // NB: The op table of ARCHITECTURE.md says what each op does. Nothing else keeps it in step with the ops.
    #[test]
    fn op_table_of_architecture_document_names_every_op() {
        let document = include_str!("../../../ARCHITECTURE.md");
        let table = &document[document.find("### 3.3 Op reference").unwrap()..document.find("### 3.4").unwrap()];
        let named: Vec<&str> = table
            .lines()
            .filter_map(|line| line.strip_prefix("| ")?.split(" |").next())
            .flat_map(|ops| ops.split(", "))
            .collect();
        let missing: Vec<&str> = Op::NAMES.iter().copied().filter(|op| !named.contains(op)).collect();
        assert!(
            missing.is_empty(),
            "ops missing from the op table of ARCHITECTURE.md: {missing:?}"
        );
        let unknown: Vec<&str> = named
            .iter()
            .copied()
            .filter(|op| !matches!(*op, "Op" | "---") && !op.starts_with("**") && !Op::NAMES.contains(op))
            .collect();
        assert!(
            unknown.is_empty(),
            "names in the op table of ARCHITECTURE.md that are no ops: {unknown:?}"
        );
    }
}
