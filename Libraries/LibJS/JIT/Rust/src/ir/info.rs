/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the compiler knows about each op, apart from how code generation lowers it (see
//! `codegen::lowering_info`): its effects, how it exits, which input it refines, whether it ends a block and which
//! inputs it takes. `Op::info()` decides all of them for every op in one exhaustive match, so that a new op cannot
//! be added without deciding each, and the passes and the verifier read them from there.

use super::BranchCondition;
use super::ElementsKind;
use super::Float64Function;
use super::Locations;
use super::Op;
use crate::bytecode::OpCode;
use crate::code::ExitKind;
use crate::code::Repr;
use crate::snapshot::CellId;
use crate::snapshot::DirectGetter;
use crate::snapshot::HelperResult;
use crate::snapshot::Intrinsic;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeProperties {
    /// May need to exit to the interpreter after it returns, resuming after
    /// the current bytecode.
    pub can_lazy_exit: bool,
    /// Calls out of JIT code; every caller-saved register is clobbered.
    pub is_call: bool,
    /// The locations it may read and write, beyond its inputs and outputs.
    pub reads: Locations,
    pub writes: Locations,
    /// May run other code (which may write any location), or invalidate
    /// the compiled code (see `Dependency`).
    pub runs_code: bool,
    pub allocates: bool,
}

impl NodeProperties {
    pub(super) const PURE: Self = Self {
        can_lazy_exit: false,
        is_call: false,
        reads: Locations::NONE,
        writes: Locations::NONE,
        runs_code: false,
        allocates: false,
    };

    /// Whether the node does nothing but compute its value, from its inputs and what it reads.
    pub fn has_no_effects(self) -> bool {
        // NB: This names every field, so that a new kind of effect does not build before it is decided here.
        let Self {
            can_lazy_exit,
            is_call: _,
            reads: _,
            writes,
            runs_code,
            allocates,
        } = self;
        !can_lazy_exit && writes.is_empty() && !runs_code && !allocates
    }

    /// Effects of a call to a runtime helper.
    fn for_helper(intrinsic: Intrinsic) -> Self {
        let call = intrinsic
            .helper_call()
            .expect("intrinsics called through a helper have one");
        // NB: Helpers that answer with a number or a boolean, and lookups,
        //     make no cells. Objects leave their shapes where a helper writes
        //     shapes, which may invalidate the code.
        Self {
            allocates: matches!(call.result, HelperResult::String | HelperResult::Value),
            reads: call.reads,
            writes: call.writes,
            runs_code: call.writes.intersects(Locations::SHAPES),
            ..Self::CALL
        }
    }

    /// Reads `reads` and has no other effect.
    const fn reading(reads: Locations) -> Self {
        Self { reads, ..Self::PURE }
    }

    /// Writes `writes` and has no other effect.
    const fn writing(writes: Locations) -> Self {
        Self { writes, ..Self::PURE }
    }

    /// Calls out of JIT code and has no other effect: it only computes its value.
    const CALL: Self = Self {
        is_call: true,
        ..Self::PURE
    };

    /// Calls out of JIT code, which may allocate.
    const ALLOCATING_CALL: Self = Self {
        is_call: true,
        allocates: true,
        ..Self::PURE
    };

    /// Stores or adds a named property through a cache.
    const STORE_PROBE: Self = Self {
        reads: Locations::NAMED,
        writes: Locations::NAMED,
        allocates: true,
        ..Self::PURE
    };

    /// Runs code of the program: a call that may do anything and exit after it returns.
    const RUNS_ANYTHING: Self = Self {
        can_lazy_exit: true,
        is_call: true,
        reads: Locations::ALL,
        writes: Locations::ALL,
        runs_code: true,
        allocates: true,
    };
}

/// The inputs an op takes, which the verifier checks every node against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inputs {
    /// Exactly these, in this order.
    Exactly(&'static [Repr]),
    /// These, then any number of `rest`.
    AtLeast(&'static [Repr], Repr),
    /// The first ones, then either none or all of the others.
    WithOptional(&'static [Repr], &'static [Repr]),
    /// The receiver and the arguments of the intrinsic's `HelperCall`.
    HelperCall(Intrinsic),
    /// Not checked by their representations: phis take one input per predecessor, of their own representation (which
    /// the verifier checks with the predecessors), constants take none, and `StoreSlot` stores any value.
    Unchecked,
}

impl Inputs {
    const NONE: Self = Self::Exactly(&[]);
    const TAGGED: Self = Self::Exactly(&[Repr::Tagged]);
    const TAGGED_2: Self = Self::Exactly(&[Repr::Tagged, Repr::Tagged]);
    const TAGGED_3: Self = Self::Exactly(&[Repr::Tagged, Repr::Tagged, Repr::Tagged]);
    const INT32: Self = Self::Exactly(&[Repr::Int32]);
    const INT32_2: Self = Self::Exactly(&[Repr::Int32, Repr::Int32]);
    const INT32_3: Self = Self::Exactly(&[Repr::Int32, Repr::Int32, Repr::Int32]);
    const FLOAT64: Self = Self::Exactly(&[Repr::Float64]);
    const FLOAT64_2: Self = Self::Exactly(&[Repr::Float64, Repr::Float64]);
    const BOOL: Self = Self::Exactly(&[Repr::Bool]);
    const POINTER: Self = Self::Exactly(&[Repr::Pointer]);
    const POINTER_2: Self = Self::Exactly(&[Repr::Pointer, Repr::Pointer]);
    const POINTER_INT32: Self = Self::Exactly(&[Repr::Pointer, Repr::Int32]);
    /// An object and its `CellAddress`.
    const OBJECT: Self = Self::Exactly(&[Repr::Tagged, Repr::Pointer]);
    /// An object, a value and the object's `CellAddress`.
    const OBJECT_VALUE: Self = Self::Exactly(&[Repr::Tagged, Repr::Tagged, Repr::Pointer]);
    /// Any number of tagged values.
    const TAGGED_ANY: Self = Self::AtLeast(&[], Repr::Tagged);
    /// An object and a key, and if the key is the key of a for-in loop's property iterator cache at an index, that
    /// cache’s address and the index.
    const OBJECT_KEY: Self = Self::WithOptional(&[Repr::Tagged, Repr::Tagged], &[Repr::Pointer, Repr::Int32]);

    /// The representations of `count` inputs, if they are of this signature, or `None` if `count` is wrong. A
    /// `HelperCall` of an intrinsic without one, and `Unchecked`, accept anything.
    pub fn reprs(self, count: usize) -> Result<Option<impl Iterator<Item = Repr>>, usize> {
        let takes = match self {
            Inputs::Exactly(reprs) if reprs.len() == count => true,
            Inputs::Exactly(reprs) => return Err(reprs.len()),
            Inputs::AtLeast(first, _) if count >= first.len() => true,
            Inputs::AtLeast(first, _) => return Err(first.len()),
            Inputs::WithOptional(first, optional) => {
                if count != first.len() && count != first.len() + optional.len() {
                    return Err(first.len());
                }
                true
            }
            Inputs::HelperCall(intrinsic) => {
                let Some(call) = intrinsic.helper_call() else {
                    return Ok(None);
                };
                match call.values_input() {
                    Some(first) if count < first => return Err(first),
                    None if call.arguments.len() + 1 != count => return Err(call.arguments.len() + 1),
                    _ => true,
                }
            }
            Inputs::Unchecked => false,
        };
        Ok(takes.then(|| (0..count).map(move |index| self.repr(index))))
    }

    /// The representation of input `index`, of a count of inputs that `reprs()` accepts.
    fn repr(self, index: usize) -> Repr {
        match self {
            Inputs::Exactly(reprs) => reprs[index],
            Inputs::AtLeast(first, rest) => first.get(index).copied().unwrap_or(rest),
            Inputs::WithOptional(first, optional) => first
                .get(index)
                .copied()
                .unwrap_or_else(|| optional[index - first.len()]),
            Inputs::HelperCall(intrinsic) => {
                let call = intrinsic.helper_call().expect("the intrinsic has a helper call");
                match index {
                    0 => Repr::from(call.receiver),
                    // NB: Inputs past the operands are those of a last `HelperOperand::Values`.
                    _ => call.arguments.get(index - 1).copied().map_or(Repr::Tagged, Repr::from),
                }
            }
            Inputs::Unchecked => unreachable!("unchecked inputs have no representations"),
        }
    }
}

/// What the compiler knows about an op (see `Op::info()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpInfo {
    // For a helper call the signature supplies both its inputs and its effects.
    // Look up the signature only for queries that need it.
    fixed_properties: NodeProperties,
    /// Why the node exits to the interpreter, if it can exit eagerly: before its side effects, resuming at the
    /// current bytecode.
    pub exit_kind: Option<ExitKind>,
    /// For checks and refinements, whose value is an input known to pass them: which input that is (see
    /// "Refinements" in `Op`).
    pub refined_input: Option<usize>,
    /// Whether it ends its block (see `Op::successors()`).
    pub is_control: bool,
    /// Whether its value is never the empty value (see `Graph::is_known_non_empty()`, which decides constants, slots
    /// and phis itself). False is always safe.
    pub never_empty: bool,
    /// Whether loads after it may rely on it without having it as an input, so that they stay after it.
    pub guards_later_loads: bool,
    pub inputs: Inputs,
}

impl OpInfo {
    #[inline]
    pub fn properties(&self) -> NodeProperties {
        match self.inputs {
            Inputs::HelperCall(intrinsic) => NodeProperties::for_helper(intrinsic),
            _ => self.fixed_properties,
        }
    }

    /// An op without effects or exits, taking `inputs`.
    const fn pure(inputs: Inputs) -> Self {
        Self {
            fixed_properties: NodeProperties::PURE,
            exit_kind: None,
            refined_input: None,
            is_control: false,
            never_empty: false,
            guards_later_loads: false,
            inputs,
        }
    }

    /// A helper call takes its effects from the signature in `properties()`.
    const fn helper_call(intrinsic: Intrinsic) -> Self {
        Self {
            inputs: Inputs::HelperCall(intrinsic),
            ..Self::pure(Inputs::NONE)
        }
    }

    /// A check of input 0 that exits with `kind` where it fails, and has that input, refined, as its value.
    const fn check(kind: ExitKind, inputs: Inputs) -> Self {
        Self {
            exit_kind: Some(kind),
            refined_input: Some(0),
            ..Self::pure(inputs)
        }
    }

    /// A check of memory in `reads` that exits with `kind` where it fails, for the nodes after it.
    const fn guard(kind: ExitKind, reads: Locations) -> Self {
        Self {
            fixed_properties: NodeProperties::reading(reads),
            exit_kind: Some(kind),
            guards_later_loads: true,
            ..Self::pure(Inputs::NONE)
        }
    }

    /// A control node taking `inputs`.
    const fn control(inputs: Inputs) -> Self {
        Self {
            is_control: true,
            ..Self::pure(inputs)
        }
    }

    const fn with_properties(self, properties: NodeProperties) -> Self {
        Self {
            fixed_properties: properties,
            ..self
        }
    }

    const fn exiting(self, kind: ExitKind) -> Self {
        Self {
            exit_kind: Some(kind),
            ..self
        }
    }

    const fn never_empty(self) -> Self {
        Self {
            never_empty: true,
            ..self
        }
    }
}

impl Op<'_> {
    /// What the compiler knows about the op.
    ///
    /// OPTIMIZATION: Marked `#[inline(always)]` so each narrow accessor (`properties`, `exit_kind`,
    /// `refined_input`, `is_control`, `never_empty`) lets LLVM discard unused fields (especially the
    /// large `Inputs` enum, which only the IR verifier reads) and lower each query to a compact
    /// lookup table or small branch.
    #[inline(always)]
    pub fn info(&self) -> OpInfo {
        use Inputs as I;
        use NodeProperties as P;
        match self {
            Op::Constant(_) | Op::Phi => OpInfo::pure(I::Unchecked),
            Op::LoadSlot { .. } => OpInfo::pure(I::NONE).with_properties(P::reading(Locations::FRAME)),
            Op::StoreSlot { .. } => OpInfo::pure(I::Unchecked).with_properties(P::writing(Locations::FRAME)),
            Op::InitializeFrame | Op::EnsureFrameInitialized | Op::PublishFrame => {
                OpInfo::pure(I::NONE).with_properties(P::writing(Locations::FRAME))
            }
            // NB: It hands the frame's slots to the code that resumes it.
            Op::Suspend { .. } => OpInfo::pure(I::NONE).with_properties(P {
                reads: Locations::FRAME,
                writes: Locations::FRAME,
                ..P::PURE
            }),
            Op::LoadOuterEnvironment | Op::BoxCell => OpInfo::pure(I::POINTER),
            Op::LoadImmutableEnvironmentBinding { .. } => OpInfo::pure(I::POINTER).never_empty(),
            Op::LoadEnvironmentBinding { .. } => OpInfo::pure(I::POINTER)
                .with_properties(P::reading(Locations::BINDINGS.union(Locations::GLOBAL_BINDINGS))),
            Op::StoreEnvironmentBinding { .. } => OpInfo::pure(I::Exactly(&[Repr::Pointer, Repr::Tagged]))
                .with_properties(P::writing(Locations::BINDINGS.union(Locations::GLOBAL_BINDINGS))),
            Op::SetLexicalEnvironment | Op::SetLexicalAndVariableEnvironment => OpInfo::pure(I::TAGGED)
                .with_properties(P {
                    reads: Locations::FRAME,
                    writes: Locations::FRAME,
                    ..P::PURE
                }),
            Op::LeavePrivateEnvironment | Op::KeepOwnEnvironments => OpInfo::pure(I::NONE).with_properties(P {
                reads: Locations::FRAME,
                writes: Locations::FRAME,
                ..P::PURE
            }),
            Op::IsCallable => OpInfo::pure(I::TAGGED).never_empty(),
            Op::TryAwait => OpInfo::pure(I::TAGGED).with_properties(P {
                reads: Locations::ALL,
                writes: Locations::ALL,
                ..P::CALL
            }),
            Op::PrimitiveToString => OpInfo::pure(I::TAGGED).with_properties(P::ALLOCATING_CALL),
            Op::CallIntrinsic { intrinsic } => OpInfo::helper_call(*intrinsic),
            // NB: The helper asks whether @@species is unchanged. The first
            //     time a realm finds out, it makes the shape of %Array% a
            //     prototype shape to watch it, which may invalidate code.
            Op::CallArraySplice { .. } => {
                OpInfo::pure(I::AtLeast(&[Repr::Tagged, Repr::Int32, Repr::Int32], Repr::Tagged)).with_properties(P {
                    is_call: true,
                    allocates: true,
                    reads: Locations::NAMED.union(Locations::ELEMENTS_AND_COUNTS),
                    writes: Locations::ELEMENTS_AND_COUNTS.union(Locations::SHAPES),
                    runs_code: true,
                    ..P::PURE
                })
            }
            Op::ToObject => OpInfo::pure(I::TAGGED_2).with_properties(P::ALLOCATING_CALL),
            Op::ArrayCreate => {
                OpInfo::pure(I::Exactly(&[Repr::Int32, Repr::Tagged])).with_properties(P::ALLOCATING_CALL)
            }
            Op::Generic { .. } => OpInfo::pure(I::NONE).with_properties(P::RUNS_ANYTHING),
            // NB: Calls return values, never the empty value.
            Op::CallDirect { .. } | Op::CallNative { .. } => OpInfo::pure(I::TAGGED_ANY)
                .with_properties(P::RUNS_ANYTHING)
                .never_empty(),
            Op::CallNativeAccessor { part, .. } => {
                let inputs = match part {
                    super::AccessorPart::Getter => I::TAGGED,
                    super::AccessorPart::Setter => I::TAGGED_2,
                };
                OpInfo::pure(inputs).with_properties(P::RUNS_ANYTHING).never_empty()
            }
            Op::ArgumentCount => OpInfo::pure(I::NONE).with_properties(P::reading(Locations::FRAME)),
            Op::LoadFrameField { .. } => OpInfo::pure(I::NONE).with_properties(P::reading(Locations::FRAME)),
            Op::LoadArgument { .. } => OpInfo::pure(I::INT32)
                .with_properties(P::reading(Locations::FRAME))
                .exiting(ExitKind::ArgumentsIndex)
                .never_empty(),
            Op::CallForwardingArguments { .. } => OpInfo::pure(I::NONE).with_properties(P::RUNS_ANYTHING),
            Op::CheckInt32 => OpInfo::pure(I::TAGGED).exiting(ExitKind::NotInt32),
            Op::CheckNumber => OpInfo::pure(I::TAGGED).exiting(ExitKind::BadType),
            Op::BoxInt32 => OpInfo::pure(I::INT32).never_empty(),
            Op::BoxBool => OpInfo::pure(I::BOOL).never_empty(),
            Op::Int32Binary { op } => {
                let info = OpInfo::pure(I::INT32_2);
                if op.int32_can_overflow() {
                    info.exiting(ExitKind::Overflow)
                } else {
                    info
                }
            }
            Op::Int32WrappingBinary { .. } | Op::Int32Compare { .. } => OpInfo::pure(I::INT32_2),
            Op::TaggedEquals { .. } | Op::SameValue | Op::StrictlyEquals { .. } => OpInfo::pure(I::TAGGED_2),
            // NB: The elements kind of a typed array never changes.
            Op::CheckElements {
                kind: ElementsKind::TypedArray(_),
            } => OpInfo::check(ExitKind::BadElements, I::OBJECT),
            Op::CheckElements { .. } => {
                OpInfo::check(ExitKind::BadElements, I::OBJECT).with_properties(P::reading(Locations::ELEMENT_COUNTS))
            }
            Op::CheckTypedArray => OpInfo::check(ExitKind::BadElements, I::TAGGED),
            Op::CheckArray => OpInfo::check(ExitKind::BadType, I::OBJECT),
            // NB: The class of an object never changes.
            Op::CheckDate => OpInfo::check(ExitKind::BadType, I::TAGGED),
            // NB: Only a call into the runtime can revoke a proxy.
            Op::LoadProxyHandler | Op::LoadProxyTarget => OpInfo::pure(I::POINTER)
                .with_properties(P::reading(Locations::RUNTIME_FIELDS))
                .exiting(ExitKind::UnexpectedValue),
            Op::LoadDateValue => OpInfo::pure(I::POINTER).with_properties(P::reading(Locations::DATES)),
            Op::CheckPropertyAbsenceCacheable => OpInfo::check(ExitKind::BadShape, I::TAGGED),
            Op::CheckNonNegativeInt32 => OpInfo::check(ExitKind::Overflow, I::INT32),
            Op::CheckTypedArrayLength => OpInfo::check(ExitKind::SlowPath, I::INT32),
            Op::CheckUint32IsInt32 => OpInfo::check(ExitKind::NotInt32, I::INT32),
            Op::LoadTypedArrayLength | Op::LoadTypedArrayDataOffset => {
                OpInfo::pure(I::POINTER).with_properties(P::reading(Locations::TYPED_ARRAY_STORAGE))
            }
            Op::LoadAtomicTypedArrayLength | Op::LoadAtomicTypedArrayDataOffset => {
                OpInfo::pure(I::POINTER).with_properties(P::reading(Locations::TYPED_ARRAY_STORAGE))
            }
            // NB: The kind of a typed array never changes.
            Op::LoadTypedArrayKind => OpInfo::pure(I::POINTER),
            Op::TypedArrayDataAddress => OpInfo::pure(I::POINTER),
            Op::CheckTypedArrayStorage => OpInfo::check(ExitKind::OutOfBounds, I::POINTER),
            Op::CheckLoopLimit => OpInfo::pure(I::INT32_2).exiting(ExitKind::Hoisted),
            Op::CheckSliceLimit => OpInfo::pure(I::INT32_2).exiting(ExitKind::SliceBounds),
            Op::CheckBounds => OpInfo::check(ExitKind::OutOfBounds, I::INT32_2),
            Op::CheckBothBounds => OpInfo::check(ExitKind::OutOfBounds, I::INT32_3),
            Op::CheckTypedArrayBounds => {
                OpInfo::check(ExitKind::OutOfBounds, I::Exactly(&[Repr::Int32, Repr::Pointer]))
                    .with_properties(P::reading(Locations::TYPED_ARRAY_STORAGE))
            }
            Op::LoadElementChecked => OpInfo::pure(I::POINTER_INT32)
                .with_properties(P::reading(Locations::ELEMENTS.union(Locations::ELEMENT_COUNTS)))
                .exiting(ExitKind::OutOfBounds),
            Op::LoadElementOrEmpty => OpInfo::pure(I::POINTER_INT32)
                .with_properties(P::reading(Locations::ELEMENTS.union(Locations::ELEMENT_COUNTS))),
            // NB: Typed array accesses take the address of the typed array last, which keeps it alive.
            Op::LoadElementAt { kind } => {
                let inputs = match kind {
                    ElementsKind::TypedArray(_) => I::Exactly(&[Repr::Pointer, Repr::Int32, Repr::Pointer]),
                    _ => I::POINTER_INT32,
                };
                OpInfo::pure(inputs).with_properties(P::reading(kind.locations()))
            }
            // NB: Stores within the bounds change no element count.
            Op::StoreElementAt { kind } => {
                let inputs = match (kind, kind.stored_repr()) {
                    (ElementsKind::TypedArray(_), Repr::Float64) => {
                        I::Exactly(&[Repr::Pointer, Repr::Int32, Repr::Float64, Repr::Pointer])
                    }
                    (ElementsKind::TypedArray(_), _) => {
                        I::Exactly(&[Repr::Pointer, Repr::Int32, Repr::Int32, Repr::Pointer])
                    }
                    _ => I::Exactly(&[Repr::Pointer, Repr::Int32, Repr::Tagged]),
                };
                OpInfo::pure(inputs).with_properties(P::writing(kind.locations()))
            }
            // NB: DataViews and typed arrays may share their buffers.
            Op::LoadDataViewValue { .. } => {
                OpInfo::pure(I::Exactly(&[Repr::Pointer, Repr::Int32, Repr::Int32, Repr::Pointer]))
                    .with_properties(P::reading(Locations::BUFFER_BYTES))
            }
            Op::StoreDataViewValue { element } => {
                let inputs = if element.is_float() {
                    I::Exactly(&[Repr::Pointer, Repr::Int32, Repr::Float64, Repr::Int32, Repr::Pointer])
                } else {
                    I::Exactly(&[Repr::Pointer, Repr::Int32, Repr::Int32, Repr::Int32, Repr::Pointer])
                };
                OpInfo::pure(inputs).with_properties(P::writing(Locations::BUFFER_BYTES))
            }
            Op::AtomicsAccess { op, .. } => {
                let inputs = match op.operand_count() {
                    0 => I::Exactly(&[Repr::Pointer, Repr::Int32, Repr::Pointer]),
                    1 => I::Exactly(&[Repr::Pointer, Repr::Int32, Repr::Int32, Repr::Pointer]),
                    _ => I::Exactly(&[Repr::Pointer, Repr::Int32, Repr::Int32, Repr::Int32, Repr::Pointer]),
                };
                OpInfo::pure(inputs).with_properties(P {
                    reads: Locations::BUFFER_BYTES,
                    writes: Locations::SYNCHRONIZED,
                    ..P::PURE
                })
            }
            // NB: Atomics.pause() is no synchronization point: the memory model
            //     gives it no events, so it writes no more than `HOST_TIME`.
            Op::SpinLoopHint => OpInfo::pure(I::NONE).with_properties(P::writing(Locations::HOST_TIME)),
            Op::CheckNotHole => OpInfo::check(ExitKind::OutOfBounds, I::TAGGED).never_empty(),
            Op::CheckInitialized => OpInfo::check(ExitKind::Uninitialized, I::TAGGED).never_empty(),
            Op::CellAddress => OpInfo::pure(I::TAGGED),
            Op::AllocateObject { .. } => OpInfo::pure(I::NONE)
                .with_properties(P {
                    allocates: true,
                    ..P::PURE
                })
                .never_empty(),
            Op::InitializeNamed { .. } => {
                OpInfo::pure(I::WithOptional(&[Repr::Tagged, Repr::Tagged], &[Repr::Pointer]))
                    .with_properties(P::writing(Locations::NAMED_SLOTS))
            }
            // NB: Virtual objects are in no block, so the verifier sees no inputs of theirs.
            Op::VirtualObject { .. } => OpInfo::pure(I::Unchecked),
            Op::AllocateArray { .. } => OpInfo::pure(I::NONE)
                .with_properties(P {
                    allocates: true,
                    ..P::PURE
                })
                .never_empty(),
            Op::InitializeElement { .. } => OpInfo::pure(I::TAGGED_2).with_properties(P::writing(Locations::ELEMENTS)),
            Op::AllocateFunction { .. } => OpInfo::pure(I::POINTER_2)
                .with_properties(P {
                    allocates: true,
                    ..P::PURE
                })
                .never_empty(),
            Op::AllocateEnvironment { .. } => OpInfo::pure(I::TAGGED)
                .with_properties(P {
                    allocates: true,
                    ..P::PURE
                })
                .never_empty(),
            Op::AllocateFunctionEnvironment { .. } => OpInfo::pure(I::TAGGED_2)
                .with_properties(P {
                    allocates: true,
                    ..P::PURE
                })
                .never_empty(),
            Op::SliceArguments => OpInfo::pure(I::TAGGED)
                .with_properties(P {
                    is_call: true,
                    reads: Locations::FRAME,
                    allocates: true,
                    ..P::PURE
                })
                .exiting(ExitKind::ArgumentsIndex)
                .never_empty(),
            Op::CheckNoAlias => OpInfo::pure(I::TAGGED_2).exiting(ExitKind::Hoisted),
            Op::CheckIdentityComparable => OpInfo::check(ExitKind::BadType, I::TAGGED_2),
            Op::CheckString => OpInfo::check(ExitKind::BadType, I::TAGGED).never_empty(),
            Op::CheckObject => OpInfo::check(ExitKind::NotObject, I::TAGGED).never_empty(),
            Op::CheckObjectOrNull => OpInfo::check(ExitKind::BadType, I::TAGGED).never_empty(),
            Op::CheckClosure { .. } => OpInfo::check(ExitKind::BadClosure, I::TAGGED),
            Op::LoadFunctionEnvironment { .. } => OpInfo::pure(I::POINTER),
            Op::CheckValue { kind, .. } => OpInfo::check(*kind, I::TAGGED),
            Op::EmptyToUndefined | Op::Typeof => OpInfo::pure(I::TAGGED).never_empty(),
            Op::TypeofIs { .. } => OpInfo::pure(I::TAGGED),
            Op::CheckShape { .. } => {
                OpInfo::check(ExitKind::BadShape, I::OBJECT).with_properties(P::reading(Locations::SHAPES))
            }
            Op::LoadDefaultPropertyCount => OpInfo::pure(I::POINTER)
                .with_properties(P::reading(Locations::SHAPES))
                .exiting(ExitKind::BadShape),
            Op::CheckPrototypeChainValid { .. } => OpInfo::guard(ExitKind::BadShape, Locations::SHAPES),
            Op::GetPrototypeOf { .. } => OpInfo::pure(I::TAGGED).with_properties(P::reading(Locations::SHAPES)),
            Op::HasInPrototypeChain => OpInfo::pure(I::TAGGED_2)
                .with_properties(P::reading(Locations::SHAPES))
                .exiting(ExitKind::BadType),
            // NB: Reading everything keeps loops whose code may invalidate
            //     the code from hoisting it.
            Op::AssumeValid | Op::AssumeLegacyArgumentsUnread => OpInfo::guard(ExitKind::Invalidated, Locations::ALL),
            Op::CheckInterrupt => OpInfo::pure(I::NONE)
                .with_properties(P::writing(Locations::INTERRUPT))
                .exiting(ExitKind::Interrupted),
            Op::LoadGlobalBinding { .. } => OpInfo::pure(I::NONE)
                .with_properties(P::reading(Locations::GLOBAL_BINDINGS))
                .exiting(ExitKind::BadShape),
            Op::StoreGlobalBinding { .. } => OpInfo::pure(I::TAGGED)
                .with_properties(P {
                    reads: Locations::GLOBAL_BINDINGS,
                    writes: Locations::GLOBAL_BINDINGS,
                    ..P::PURE
                })
                .exiting(ExitKind::BadShape),
            Op::CheckAccessorFunction { .. } => {
                OpInfo::check(ExitKind::UnexpectedValue, I::OBJECT).with_properties(P::reading(Locations::NAMED_SLOTS))
            }
            Op::LoadAccessorFunction { .. } => OpInfo::pure(I::OBJECT)
                .with_properties(P::reading(Locations::NAMED_SLOTS))
                .exiting(ExitKind::BadCallTarget),
            Op::LoadDirectGetter { descriptor, .. } => OpInfo::pure(I::POINTER)
                .with_properties(if descriptor.field.immutable {
                    P::PURE
                } else {
                    P::reading(Locations::RUNTIME_FIELDS)
                })
                .exiting(ExitKind::SlowPath)
                .never_empty(),
            // NB: Only elements have holes: a named property always holds a value.
            Op::LoadNamed { holds_data, .. } => {
                let info = OpInfo::pure(I::OBJECT)
                    .with_properties(P::reading(Locations::NAMED_SLOTS))
                    .never_empty();
                if *holds_data {
                    info
                } else {
                    info.exiting(ExitKind::BadShape)
                }
            }
            Op::AddNamed { .. } => OpInfo::pure(I::OBJECT_VALUE).with_properties(P {
                reads: Locations::NAMED,
                writes: Locations::NAMED,
                ..P::PURE
            }),
            // NB: Stores to a property an object has change no shape.
            Op::StoreNamed { holds_data, .. } => {
                let info = OpInfo::pure(I::OBJECT_VALUE).with_properties(P {
                    reads: Locations::NAMED_SLOTS,
                    writes: Locations::NAMED_SLOTS,
                    ..P::PURE
                });
                if *holds_data {
                    info
                } else {
                    info.exiting(ExitKind::BadShape)
                }
            }
            Op::Jump { .. } | Op::Unreachable => OpInfo::control(I::NONE),
            Op::Branch { condition, .. } => OpInfo::control(I::Exactly(condition.input_reprs())),
            Op::Return => OpInfo::control(I::TAGGED),
            Op::BranchOnPc { .. } | Op::Int32Switch { .. } => OpInfo::control(I::INT32),
            Op::ShapeSwitch { .. } => OpInfo::control(I::OBJECT)
                .with_properties(P::reading(Locations::SHAPES))
                .exiting(ExitKind::BadShape),
            Op::Exit { kind } => OpInfo::control(I::NONE).exiting(*kind),
            Op::Refine { condition, .. } => OpInfo {
                refined_input: Some(0),
                ..OpInfo::pure(I::Exactly(condition.input_reprs()))
            },
            Op::CallSlowPath {
                saves_registers,
                opcode,
                ..
            } => OpInfo {
                // NB: These have a language value as their result.
                never_empty: matches!(
                    opcode,
                    OpCode::Call
                        | OpCode::CallConstruct
                        | OpCode::GetById
                        | OpCode::GetByValue
                        | OpCode::GetLength
                        | OpCode::GetGlobal
                        | OpCode::Add
                ),
                ..OpInfo::pure(I::TAGGED_ANY).with_properties(if *saves_registers {
                    // NB: The slow path saves the registers it clobbers, so the node
                    //     is not a call for the register allocator.
                    P {
                        reads: Locations::ALL,
                        writes: Locations::ALL,
                        runs_code: true,
                        allocates: true,
                        ..P::PURE
                    }
                } else {
                    P::RUNS_ANYTHING
                })
            },
            Op::UnboxInt32 | Op::UnboxDouble => OpInfo::pure(I::TAGGED),
            Op::Int32Abs | Op::Int32CountLeadingZeros | Op::Int32ToFloat64 => OpInfo::pure(I::INT32),
            Op::Int32Min | Op::Int32Max | Op::Uint32Min => OpInfo::pure(I::INT32_2),
            Op::BoolToInt32 => OpInfo::pure(I::BOOL),
            Op::BoxFloat64 => OpInfo::pure(I::FLOAT64).never_empty(),
            Op::Float64Unary { .. } | Op::Float64ToInt32 | Op::Float64ToUint8Clamped => OpInfo::pure(I::FLOAT64),
            Op::Float64Binary { .. } | Op::Float64Min | Op::Float64Max | Op::Float64Compare { .. } => {
                OpInfo::pure(I::FLOAT64_2)
            }
            Op::CallFloat64Function { function } => {
                let inputs = match function {
                    Float64Function::Random => I::POINTER,
                    _ => I::Exactly(&[Repr::Float64; 4][..function.argument_count()]),
                };
                let properties = match function {
                    Float64Function::Random => P {
                        reads: Locations::RANDOM_GENERATOR,
                        writes: Locations::RANDOM_GENERATOR,
                        ..P::CALL
                    },
                    Float64Function::DateNow => P {
                        reads: Locations::HOST_TIME,
                        writes: Locations::HOST_TIME,
                        ..P::CALL
                    },
                    Float64Function::DateGetter(getter) if getter.is_local() => P {
                        reads: Locations::DATES,
                        ..P::CALL
                    },
                    _ => P::CALL,
                };
                OpInfo::pure(inputs).with_properties(properties)
            }
            Op::CheckFloat64Int32 => OpInfo::pure(I::FLOAT64).exiting(ExitKind::NotInt32),
            Op::Uint32ToFloat64 => OpInfo::pure(I::INT32),
            Op::StringAddress => OpInfo::pure(I::TAGGED),
            // NB: Strings never change. These take the refinements of the
            //     checks they rely on as inputs.
            Op::StringLength => OpInfo::pure(I::POINTER),
            Op::LoadStringCodeUnit => OpInfo::pure(I::POINTER_INT32),
            Op::LoadStringCodePoint => OpInfo::pure(I::Exactly(&[Repr::Pointer, Repr::Int32, Repr::Int32])),
            Op::SingleCharacterString => OpInfo::pure(I::INT32),
            Op::StringOrder => OpInfo::pure(I::POINTER_2),
            Op::StringsEqual { .. } | Op::StringEqualsValue { .. } => OpInfo::pure(I::TAGGED_2),
            // NB: Where these result in the empty value, they do so until the
            //     slow path ran.
            Op::ConcatenateStrings { .. } => OpInfo::pure(I::TAGGED_2).with_properties(P {
                allocates: true,
                ..P::PURE
            }),
            Op::IntegerToString => OpInfo::pure(I::INT32),
            // NB: It reads the shape of the array too.
            Op::CheckAppendableArray => {
                OpInfo::check(ExitKind::SlowPath, I::OBJECT).with_properties(P::reading(Locations::ALL))
            }
            Op::LoadElementsLength | Op::LoadElementsCapacity => {
                OpInfo::pure(I::POINTER).with_properties(P::reading(Locations::ELEMENT_COUNTS))
            }
            Op::PopElement => OpInfo::pure(I::Exactly(&[Repr::Pointer, Repr::Int32])).with_properties(P {
                reads: Locations::ELEMENTS_AND_COUNTS,
                writes: Locations::ELEMENTS_AND_COUNTS,
                ..P::PURE
            }),
            Op::AppendElement => {
                OpInfo::pure(I::Exactly(&[Repr::Pointer, Repr::Int32, Repr::Tagged])).with_properties(P {
                    reads: Locations::ELEMENTS_AND_COUNTS,
                    writes: Locations::ELEMENTS_AND_COUNTS,
                    ..P::PURE
                })
            }
            Op::CallArrayPush => OpInfo::pure(I::TAGGED_2).with_properties(P {
                reads: Locations::ELEMENTS_AND_COUNTS,
                writes: Locations::ELEMENTS_AND_COUNTS,
                allocates: true,
                ..P::PURE
            }),
            Op::CallStoreIndexedElement => OpInfo::pure(I::Exactly(&[Repr::Pointer, Repr::Int32, Repr::Tagged]))
                .with_properties(P {
                    reads: Locations::ELEMENTS_AND_COUNTS,
                    writes: Locations::ELEMENTS_AND_COUNTS,
                    allocates: true,
                    ..P::PURE
                }),
            // NB: The runtime watches the intrinsics anew with new watchpoint sets once the old ones fired.
            Op::OpenArrayIteration => OpInfo::pure(I::TAGGED).with_properties(P {
                reads: Locations::ALL,
                allocates: true,
                ..P::PURE
            }),
            Op::LoadArrayIteratorArray | Op::LoadArrayIteratorIndex => {
                OpInfo::pure(I::POINTER).with_properties(P::reading(Locations::ITERATORS))
            }
            Op::StoreArrayIteratorIndex => {
                OpInfo::pure(I::POINTER_INT32).with_properties(P::writing(Locations::ITERATORS))
            }
            Op::FinishArrayIterator => OpInfo::pure(I::POINTER).with_properties(P::writing(Locations::ITERATORS)),
            Op::OpenPropertyIteration => OpInfo::pure(I::TAGGED).with_properties(P::reading(Locations::ALL)),
            // NB: The keys of a cache never change.
            Op::LoadPropertyIteratorKeyCount => OpInfo::pure(I::POINTER),
            Op::LoadPropertyIteratorKey => OpInfo::pure(I::POINTER_INT32),
            // NB: The slow path call leaves its outputs where the node reads
            //     them, so it stays right after the call (which the verifier
            //     checks). Its input, the call, ties it there.
            Op::SlowPathOutput { .. } => OpInfo::pure(I::TAGGED),
            Op::ProbePropertyCache { native_getters, .. } => {
                OpInfo::pure(I::TAGGED).with_properties(P::reading(probe_reads(native_getters)))
            }
            Op::ProbeKeyedCache { native_getters, .. } => {
                OpInfo::pure(I::OBJECT_KEY).with_properties(P::reading(probe_reads(native_getters)))
            }
            // NB: A read past the end looks at the prototype chain: which
            //     prototypes there are, and whether they have indexed properties.
            Op::ProbeDirectIndexedGetter { reads_past_end } => {
                let reads = if *reads_past_end {
                    Locations::RUNTIME_FIELDS
                        .union(Locations::SHAPES)
                        .union(Locations::ELEMENT_COUNTS)
                } else {
                    Locations::RUNTIME_FIELDS
                };
                OpInfo::pure(I::Exactly(&[Repr::Tagged, Repr::Int32])).with_properties(P::reading(reads))
            }
            // NB: Additions may grow the object's storage.
            Op::ProbePropertyStore { .. } => OpInfo::pure(I::TAGGED_2).with_properties(P::STORE_PROBE),
            Op::ProbeKeyedStore { .. } | Op::ProbeFieldDefinition { .. } => {
                OpInfo::pure(I::TAGGED_3).with_properties(P::STORE_PROBE)
            }
            // NB: Global variables are properties of the global object and
            //     bindings of the global declarative environment.
            Op::ProbeGlobalCache { .. } => OpInfo::pure(I::POINTER_2).with_properties(P::reading(Locations::ALL)),
            Op::ProbeGlobalStore { .. } => OpInfo::pure(I::Exactly(&[Repr::Tagged, Repr::Pointer, Repr::Pointer]))
                .with_properties(P {
                    reads: Locations::ALL,
                    writes: Locations::ALL,
                    runs_code: true,
                    ..P::PURE
                }),
            Op::ProbeHasProperty { .. } => OpInfo::pure(I::OBJECT_KEY).with_properties(P::reading(Locations::ALL)),
        }
    }

    pub fn properties(&self) -> NodeProperties {
        self.info().properties()
    }

    /// Whether this op clobbers the caller-saved registers. Lowering
    /// asks this of every node without needing its other effects.
    #[inline]
    pub fn is_call(&self) -> bool {
        let info = self.info();
        matches!(info.inputs, Inputs::HelperCall(_)) || info.fixed_properties.is_call
    }

    /// Why this node exits to the interpreter, if it can exit eagerly.
    pub fn exit_kind(&self) -> Option<ExitKind> {
        self.info().exit_kind
    }

    /// Whether the node may exit to the interpreter before its side effects,
    /// resuming at the current bytecode: whether it has an exit kind.
    #[inline]
    pub fn can_eager_exit(&self) -> bool {
        self.exit_kind().is_some()
    }

    /// For checks and refinements, whose value is an input known to pass
    /// them: which input that is (see "Refinements" in `Op`).
    #[inline]
    pub fn refined_input(&self) -> Option<usize> {
        self.info().refined_input
    }

    /// Whether input 0 is known to be an object after this check or refinement.
    pub fn checks_object(&self) -> bool {
        matches!(
            self,
            Op::CheckObject
                | Op::CheckElements { .. }
                | Op::CheckTypedArray
                | Op::CheckAppendableArray
                | Op::CheckArray
                | Op::CheckDate
                | Op::Refine {
                    condition: BranchCondition::Object | BranchCondition::ElementsKind(_),
                    holds: true,
                }
        )
    }

    pub fn is_control(&self) -> bool {
        self.info().is_control
    }

    pub fn never_empty(&self) -> bool {
        self.info().never_empty
    }

    /// Whether the node accesses the storage of a typed array or a DataView
    /// at its `TypedArrayDataAddress`, input 0, and takes the address of the
    /// view as its last input, which keeps the view alive.
    pub fn accesses_view_storage(&self) -> bool {
        matches!(
            self,
            Op::LoadElementAt {
                kind: ElementsKind::TypedArray(_),
            } | Op::StoreElementAt {
                kind: ElementsKind::TypedArray(_),
            } | Op::LoadDataViewValue { .. }
                | Op::StoreDataViewValue { .. }
                | Op::AtomicsAccess { .. }
        )
    }
}

/// What a property probe reads: named properties, and the fields of host
/// objects where it reads them for direct getters among `native_getters`.
fn probe_reads(native_getters: &[(CellId, Option<&DirectGetter>)]) -> Locations {
    if native_getters.iter().any(|(_, descriptor)| descriptor.is_some()) {
        Locations::NAMED.union(Locations::RUNTIME_FIELDS)
    } else {
        Locations::NAMED
    }
}

impl BranchCondition {
    /// The representations of the inputs a branch on the condition (and a `Refine` of it) takes.
    pub fn input_reprs(self) -> &'static [Repr] {
        match self {
            BranchCondition::Bool => &[Repr::Bool],
            BranchCondition::Truthy
            | BranchCondition::Nullish
            | BranchCondition::Undefined
            | BranchCondition::Object
            | BranchCondition::NonNegativeInt32
            | BranchCondition::Int32Value
            | BranchCondition::Int32Payload
            | BranchCondition::Int32OrBoolean
            | BranchCondition::Double
            | BranchCondition::String
            | BranchCondition::Date
            | BranchCondition::Builtin(_)
            | BranchCondition::Accessor { .. } => &[Repr::Tagged],
            BranchCondition::IndexInBounds | BranchCondition::Int32(_) | BranchCondition::Int32Test { .. } => {
                &[Repr::Int32, Repr::Int32]
            }
            BranchCondition::IndexInBothBounds => &[Repr::Int32, Repr::Int32, Repr::Int32],
            BranchCondition::PlainNamedObject(_)
            | BranchCondition::MagicalLength
            | BranchCondition::Extensible
            | BranchCondition::OrdinaryIsExtensible
            | BranchCondition::HtmlDdaObject
            | BranchCondition::HoleFillableArray
            | BranchCondition::ArrayIterator(_)
            | BranchCondition::ProxyObject
            | BranchCondition::DataView
            | BranchCondition::TypedArray
            | BranchCondition::NoInheritedElements
            | BranchCondition::ArrayWithRealmArrayPrototypeAndNoNamedProperties
            | BranchCondition::HoldsValidWatchpointSet => &[Repr::Pointer],
            BranchCondition::PropertyIteratorCacheValid => &[Repr::Pointer, Repr::Pointer],
            BranchCondition::ElementsKind(_) | BranchCondition::Shape(_) => &[Repr::Tagged, Repr::Pointer],
            BranchCondition::Float64(_) => &[Repr::Float64, Repr::Float64],
            BranchCondition::TaggedEquals { .. } | BranchCondition::IdentityComparable => &[Repr::Tagged, Repr::Tagged],
        }
    }
}
