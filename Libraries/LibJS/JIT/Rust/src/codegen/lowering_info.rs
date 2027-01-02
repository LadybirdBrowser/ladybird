/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the lowering of each node needs from register allocation and the frame layout, declared next to the
//! lowerings in one exhaustive match (`lowering_info()`): where its inputs and its output are, how many temps it
//! takes, what it clobbers out of line, and which parts of the JIT frame it uses. The register allocator, its verifier
//! and the frame layout read it from here, and code generation checks that each lowering takes exactly the temps it
//! declares and uses the saves area only where it says so (see `Codegen::verify_lowerings()`).

use super::Codegen;
use super::DIRECT_CALL_TEMPS;
use super::SlowPathCall;
use super::call::PROXY_GET_RECORD_BYTES;
use super::elements::store_takes_temp;
use super::slow_path_call;
use crate::asm::Gpr;
use crate::asm::PortableMacroAssembler;
use crate::code::Repr;
use crate::debug_text::DebugText;
use crate::ir::BinaryOp;
use crate::ir::BlockId;
use crate::ir::BranchCondition;
use crate::ir::ElementsKind;
use crate::ir::Float64UnaryOp;
use crate::ir::Node;
use crate::ir::NodeId;
use crate::ir::Op;

/// A register of the target's calling convention, which the register allocator resolves (see
/// `RegisterSet::fixed()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixedRegister {
    /// Argument register `n` of calls.
    Argument(u8),
    /// The register calls return their (first) result in.
    Return,
    /// The register shifts by a register amount take the amount in, on targets that have one (see
    /// `RegisterSet::shift_amount_gpr`).
    ShiftAmount,
}

/// Where a node finds one of its inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InputConstraint {
    #[default]
    Register,
    Fixed(FixedRegister),
    /// A register, or the constant itself if the input is one, which code
    /// generation uses as an immediate.
    RegisterOrConstant,
    /// Wherever the value is: a register, its stack slot or a constant.
    Anywhere,
    /// The amount of a shift: the constant itself if the input is one, which code generation uses as an immediate,
    /// and otherwise the register the target shifts by, or any register on targets that shift by any (see
    /// `RegisterSet::resolve()`).
    ShiftAmount,
}

/// Where a node finds each of its inputs. It is a plain value, whatever the number of inputs: the first inputs each
/// have their own constraint, and one rule gives the constraints of all the inputs after them.
#[derive(Debug, Clone, Copy)]
pub struct InputConstraints {
    /// How many inputs the node has.
    len: usize,
    first: [InputConstraint; Self::FIRST_COUNT],
    rest: RestConstraint,
}

/// Where a node finds its inputs after the first ones.
#[derive(Debug, Clone, Copy)]
enum RestConstraint {
    /// Each of them as this says.
    Each(InputConstraint),
    /// Each of them in the argument register after that of the input before it.
    NextArgument,
}

impl InputConstraints {
    /// How many of the first inputs have their own constraint.
    const FIRST_COUNT: usize = 5;

    /// The constraints of `len` inputs that the node finds each as `constraint` says.
    fn all(constraint: InputConstraint, len: usize) -> Self {
        Self {
            len,
            first: [constraint; Self::FIRST_COUNT],
            rest: RestConstraint::Each(constraint),
        }
    }

    /// The constraints of `len` inputs that the node finds in the argument registers after the first one, in order.
    fn arguments_after_the_first(len: usize) -> Self {
        Self {
            len,
            first: core::array::from_fn(|index| InputConstraint::Fixed(FixedRegister::Argument(index as u8 + 1))),
            rest: RestConstraint::NextArgument,
        }
    }

    /// How many inputs have a constraint.
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Where the node finds input `index`.
    pub fn get(&self, index: usize) -> InputConstraint {
        assert!(index < self.len, "the node has an input {index}");
        match (self.first.get(index), self.rest) {
            (Some(constraint), _) => *constraint,
            (None, RestConstraint::Each(constraint)) => constraint,
            (None, RestConstraint::NextArgument) => InputConstraint::Fixed(FixedRegister::Argument(index as u8 + 1)),
        }
    }

    /// Makes the node find input `index`, one of the first inputs, as `constraint` says.
    fn set(&mut self, index: usize, constraint: InputConstraint) {
        assert!(index < self.len, "the node has an input {index}");
        self.first[index] = constraint;
    }

    /// Makes the node find each input from `index` on as `constraint` says.
    fn set_from(&mut self, index: usize, constraint: InputConstraint) {
        if let Some(first) = self.first.get_mut(index..) {
            first.fill(constraint);
        }
        self.rest = RestConstraint::Each(constraint);
    }
}

// NB: Two values are equal if they say the same about each input.
impl PartialEq for InputConstraints {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len && (0..self.len).all(|index| self.get(index) == other.get(index))
    }
}

impl Eq for InputConstraints {}

/// Where a node puts its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputConstraint {
    None,
    Register,
    /// The register calls return their result in.
    Return,
}

/// Which inputs a node computes its output from as two-address instructions do (those that write their result over an
/// operand), so that the output may take the register of such an input where it dies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InPlace {
    Never,
    FirstInput,
    /// Input 0 or input 1: the operation is commutative.
    EitherInput,
}

impl InPlace {
    /// How many inputs, from the first one on, the output may take the register of.
    pub fn input_count(self) -> usize {
        match self {
            InPlace::Never => 0,
            InPlace::FirstInput => 1,
            InPlace::EitherInput => 2,
        }
    }
}

/// The registers a node's code clobbers, beyond its temps, its output and the scratch register.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clobbers {
    Nothing,
    /// Every register a call clobbers that holds no value living across the node: its out of line code calls the
    /// runtime, saving the registers of both classes that hold such values (see `Codegen::emit_save_across_call()`
    /// and `Codegen::emit_call_slow_path()`).
    Unsaved,
    /// Every register a call clobbers: it is a call (`NodeProperties::is_call`).
    CallerSaved,
}

/// The part of the operand record (see `Locals::record`) a node's code uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Record {
    None,
    Bytes(u32),
    /// The operands of the slow path of its instruction, and the stack arguments of its call, which the frame layout
    /// sizes from the bytecode (see `Codegen::lay_out_frame()`).
    SlowPathOperands,
    /// Nothing, but the arguments of its `Call` are at the bottom of the machine frame for the call stub.
    CallArguments,
}

/// What the lowering of a node needs (see `lowering_info()`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweringInfo {
    pub inputs: InputConstraints,
    pub output: OutputConstraint,
    /// How many general purpose registers it computes with, besides its inputs and its output, which no input is in.
    pub temps: u8,
    pub clobbers: Clobbers,
    pub in_place: InPlace,
    /// Whether its code uses the saves area (see `Locals::saves`), wherever it runs.
    pub uses_saves_area: bool,
    /// Whether, in an inlined callee, it runs in the published frames of the inlined calls it is in (see
    /// `Codegen::emit_publish_frames()`), which also uses the saves area.
    pub publishes_frames: bool,
    /// Whether it runs a slow path or a call that may leave compiled code, so that in an inlined callee, its leave
    /// writes its frame state (see `Codegen::leave_frame_of()`).
    pub may_leave_from_inlined_callee: bool,
    pub record: Record,
}

impl LoweringInfo {
    /// Takes its inputs in registers, from which it computes its value (if it has one) in a register, and nothing else.
    #[inline(always)]
    fn plain(node: &Node) -> Self {
        Self {
            inputs: InputConstraints::all(InputConstraint::Register, node.inputs.len()),
            output: if node.repr.is_some() {
                OutputConstraint::Register
            } else {
                OutputConstraint::None
            },
            temps: 0,
            clobbers: if node.op.is_call() {
                Clobbers::CallerSaved
            } else {
                Clobbers::Nothing
            },
            in_place: InPlace::Never,
            uses_saves_area: false,
            publishes_frames: false,
            may_leave_from_inlined_callee: false,
            record: Record::None,
        }
    }

    fn with_temps(self, temps: u8) -> Self {
        Self { temps, ..self }
    }

    /// Calls the runtime out of line saving the registers that hold values living across it, in the saves area.
    fn saving_registers(self) -> Self {
        debug_assert_eq!(self.clobbers, Clobbers::Nothing, "calls clobber more");
        Self {
            clobbers: Clobbers::Unsaved,
            uses_saves_area: true,
            ..self
        }
    }

    /// Takes input `index` as an immediate if it is a constant.
    fn with_immediate(mut self, index: usize) -> Self {
        self.inputs.set(index, InputConstraint::RegisterOrConstant);
        self
    }

    /// Takes input `index` where it is, including in memory.
    fn with_anywhere(mut self, index: usize) -> Self {
        self.inputs.set(index, InputConstraint::Anywhere);
        self
    }

    /// When input `address_input` supplies the object's CellAddress, code generation reads
    /// that address instead of decoding the tagged object in input 0 (see Codegen::cell_address_of()).
    /// Keep the object live without loading it into another register.
    fn with_object_address(mut self, address_input: usize) -> Self {
        if self.inputs.len() > address_input {
            self.inputs.set(0, InputConstraint::Anywhere);
        }
        self
    }

    /// An element access of `kind`, whose last input is the typed array it accesses if it accesses one (see
    /// `keeping_view_alive()`).
    fn keeping_typed_array_alive(self, kind: ElementsKind) -> Self {
        match kind {
            ElementsKind::TypedArray(_) => self.keeping_view_alive(),
            _ => self,
        }
    }

    /// An access of the storage of a typed array or a DataView, whose last input is the view: no code reads it, so it
    /// stays wherever it is, where the garbage collector finds it up to the access (see `Op::LoadElementAt`).
    fn keeping_view_alive(mut self) -> Self {
        self.inputs.set(self.inputs.len() - 1, InputConstraint::Anywhere);
        self
    }

    /// Shifts by input `index`, which it takes as an immediate if it is a constant.
    fn with_shift_amount(mut self, index: usize) -> Self {
        self.inputs.set(index, InputConstraint::ShiftAmount);
        self
    }

    /// Calls a runtime function with the VM in the first argument register and its inputs in the next ones, returning
    /// its value.
    fn runtime_call(node: &Node) -> Self {
        Self {
            inputs: InputConstraints::arguments_after_the_first(node.inputs.len()),
            output: OutputConstraint::Return,
            ..Self::plain(node)
        }
    }
}

/// What the lowering of `node` needs. Nodes without code (constants, phis, virtual objects, refinements and legacy
/// arguments guards, which are gone before register allocation) need nothing but what every node does.
///
/// OPTIMIZATION: Inline this match and the one for branches so callers that only need a field or two
/// (e.g. the clobbers in the liveness walk) don't have to compute the others.
#[inline(always)]
pub fn lowering_info(node: &Node) -> LoweringInfo {
    let plain = LoweringInfo::plain(node);
    match &node.op {
        Op::Constant(_) | Op::Phi | Op::VirtualObject { .. } | Op::Refine { .. } | Op::AssumeLegacyArgumentsUnread => {
            plain
        }
        Op::LoadSlot { .. } | Op::StoreSlot { .. } | Op::PublishFrame | Op::Suspend { .. } => plain,
        // A value and a cursor for filling the registers and locals.
        Op::InitializeFrame | Op::EnsureFrameInitialized => plain.with_temps(2),
        Op::LoadOuterEnvironment | Op::LoadEnvironmentBinding { .. } | Op::LoadImmutableEnvironmentBinding { .. } => {
            plain
        }
        // The environment's binding values.
        Op::StoreEnvironmentBinding { .. } => plain.with_immediate(1).with_temps(1),
        Op::BoxCell
        | Op::SetLexicalEnvironment
        | Op::SetLexicalAndVariableEnvironment
        | Op::LeavePrivateEnvironment
        | Op::IsCallable
        | Op::LoadDefaultPropertyCount
        | Op::GetPrototypeOf { .. } => plain,
        // The function, besides the scratch register.
        Op::KeepOwnEnvironments => plain.with_temps(1),
        // NB: The VM is the first argument. The values of a last
        //     `HelperOperand::Values` go on the native stack from wherever
        //     they are, so their count needs no registers.
        Op::CallIntrinsic { intrinsic } => {
            let mut info = LoweringInfo::runtime_call(node);
            if let Some(first) = intrinsic.helper_call().and_then(|call| call.values_input()) {
                info.inputs.set_from(first, InputConstraint::Anywhere);
            }
            info
        }
        Op::TryAwait | Op::PrimitiveToString | Op::ToObject | Op::ArrayCreate => LoweringInfo::runtime_call(node),
        // NB: The inserted values go on the native stack from wherever they
        //     are.
        Op::CallArraySplice { .. } => {
            let mut info = LoweringInfo::runtime_call(node);
            info.inputs.set_from(3, InputConstraint::Anywhere);
            info
        }
        Op::Generic { opcode, .. } => LoweringInfo {
            output: if node.repr.is_some() {
                OutputConstraint::Return
            } else {
                OutputConstraint::None
            },
            may_leave_from_inlined_callee: true,
            record: slow_path_record(*opcode, false),
            ..plain
        },
        // NB: The call stores its operands to the frame first.
        Op::CallDirect {
            stores_operands: true,
            inlined_frame_bytes,
            ..
        }
        | Op::CallNative {
            stores_operands: true,
            inlined_frame_bytes,
            ..
        } => LoweringInfo {
            inputs: InputConstraints::all(InputConstraint::Anywhere, node.inputs.len()),
            output: OutputConstraint::Return,
            publishes_frames: *inlined_frame_bytes == 0,
            may_leave_from_inlined_callee: true,
            ..plain
        },
        // Direct and native calls with inputs build the callee's frame in
        // temps.
        Op::CallDirect {
            inlined_frame_bytes, ..
        }
        | Op::CallNative {
            inlined_frame_bytes, ..
        } => {
            let info = LoweringInfo {
                publishes_frames: *inlined_frame_bytes == 0,
                may_leave_from_inlined_callee: true,
                ..plain
            };
            if node.inputs.is_empty() {
                info
            } else {
                // Copy arguments to the frame one at a time, from wherever the allocator left them.
                let temps = match node.op {
                    Op::CallNative { .. } => 2,
                    _ => DIRECT_CALL_TEMPS,
                };
                LoweringInfo {
                    inputs: InputConstraints::all(InputConstraint::Anywhere, node.inputs.len()),
                    output: if node.repr.is_some() {
                        OutputConstraint::Return
                    } else {
                        OutputConstraint::None
                    },
                    record: match node.op {
                        Op::CallDirect { is_proxy_get: true, .. } => Record::Bytes(PROXY_GET_RECORD_BYTES),
                        _ => Record::None,
                    },
                    ..info.with_temps(temps)
                }
            }
        }
        // Native accessor calls build the callee's frame in temps, and return
        // the result. In inlined callees, they run without the frames of the
        // inlined calls they are in.
        Op::CallNativeAccessor { .. } => LoweringInfo {
            output: OutputConstraint::Return,
            may_leave_from_inlined_callee: true,
            ..plain.with_temps(DIRECT_CALL_TEMPS)
        },
        Op::ArgumentCount | Op::LoadFrameField { .. } | Op::LoadArgument { .. } => plain,
        Op::CallForwardingArguments { .. } => LoweringInfo {
            may_leave_from_inlined_callee: true,
            ..plain
        },
        Op::CheckInt32 | Op::CheckNumber | Op::BoxBool => plain,
        Op::BoxInt32 => LoweringInfo {
            in_place: InPlace::FirstInput,
            ..plain
        },
        // NB: Comparisons and int32 arithmetic take a constant right-hand side as an immediate.
        // A checked product still needs both operands to check for negative zero.
        Op::Int32Binary { op: BinaryOp::Mul } => plain.with_immediate(1),
        // The quotient of a remainder.
        Op::Int32Binary { op: BinaryOp::Mod } => plain.with_immediate(1).with_temps(1),
        Op::Int32Binary {
            op: BinaryOp::LeftShift | BinaryOp::RightShift | BinaryOp::UnsignedRightShift,
        }
        | Op::Int32WrappingBinary {
            op: BinaryOp::UnsignedRightShift,
        } => LoweringInfo {
            in_place: InPlace::FirstInput,
            ..plain.with_shift_amount(1)
        },
        Op::Int32Binary {
            op: BinaryOp::Add | BinaryOp::BitwiseAnd | BinaryOp::BitwiseOr | BinaryOp::BitwiseXor,
        }
        | Op::Int32WrappingBinary {
            op: BinaryOp::Add | BinaryOp::Mul,
        } => LoweringInfo {
            in_place: InPlace::EitherInput,
            ..plain.with_immediate(1)
        },
        Op::Int32Binary { .. } | Op::Int32WrappingBinary { .. } => LoweringInfo {
            in_place: InPlace::FirstInput,
            ..plain.with_immediate(1)
        },
        Op::Int32Compare { .. } | Op::TaggedEquals { .. } => plain.with_immediate(1),
        // The object's address.
        Op::CheckTypedArray | Op::CheckDate => plain.with_temps(1),
        Op::CheckPropertyAbsenceCacheable => plain.with_temps(1),
        Op::CheckNonNegativeInt32
        | Op::CheckTypedArrayLength
        | Op::CheckUint32IsInt32
        | Op::LoadTypedArrayLength
        | Op::LoadTypedArrayDataOffset
        | Op::LoadAtomicTypedArrayLength
        | Op::LoadAtomicTypedArrayDataOffset
        | Op::LoadTypedArrayKind
        | Op::LoadProxyHandler
        | Op::LoadProxyTarget
        | Op::LoadDateValue => plain,
        Op::TypedArrayDataAddress => LoweringInfo {
            in_place: InPlace::FirstInput,
            ..plain.with_immediate(0)
        },
        Op::CheckTypedArrayStorage => plain,
        Op::CheckBounds | Op::CheckLoopLimit | Op::CheckSliceLimit => plain.with_immediate(0).with_anywhere(1),
        Op::CheckBothBounds | Op::CheckTypedArrayBounds => plain.with_immediate(0),
        Op::LoadElementOrEmpty | Op::LoadElementChecked => plain,
        Op::LoadElementAt { kind } => plain.with_immediate(1).keeping_typed_array_alive(*kind),
        // The elements or the element address. Stores of integer and tagged constants store immediates.
        Op::StoreElementAt { kind } => {
            let info = plain
                .with_immediate(1)
                .with_temps(u8::from(store_takes_temp(*kind)))
                .keeping_typed_array_alive(*kind);
            if kind.stored_repr() == Repr::Float64 {
                info
            } else {
                info.with_immediate(2)
            }
        }
        // The address of the first byte. Constant byte indices and byte orders are immediates.
        Op::LoadDataViewValue { .. } => plain
            .with_immediate(1)
            .with_immediate(2)
            .with_temps(1)
            .keeping_view_alive(),
        // The zero-extended index, then the status of exclusive stores (see `atomic_rmw32()`).
        Op::AtomicsAccess { .. } => plain.with_temps(1).keeping_view_alive(),
        Op::SpinLoopHint => plain,
        // The address of the first byte. Stores of swapped bytes swap them in the scratch register.
        Op::StoreDataViewValue { .. } => plain
            .with_immediate(1)
            .with_immediate(3)
            .with_temps(1)
            .keeping_view_alive(),
        Op::CheckNotHole | Op::CheckInitialized | Op::CellAddress | Op::CheckElements { .. } | Op::CheckArray => plain,
        // The heap and a value.
        Op::AllocateObject { .. } => plain.with_temps(2).saving_registers(),
        // The object's property storage.
        Op::InitializeNamed { .. } => plain.with_immediate(1).with_object_address(2).with_temps(1),
        // The element storage and a value.
        Op::AllocateArray { .. } => plain.with_temps(2).saving_registers(),
        // The array's elements.
        Op::InitializeElement { .. } => plain.with_immediate(1).with_temps(1),
        // The function and a value.
        Op::AllocateFunction { .. } => plain.with_temps(2).saving_registers(),
        // The environment and a value.
        Op::AllocateEnvironment { .. } => plain.with_temps(2).saving_registers(),
        Op::AllocateFunctionEnvironment { .. } => plain.with_immediate(1).with_temps(2).saving_registers(),
        Op::SliceArguments => LoweringInfo {
            inputs: InputConstraints::all(InputConstraint::Fixed(FixedRegister::Argument(2)), 1),
            output: OutputConstraint::Return,
            ..plain
        },
        // The guarded object is loop invariant and may be spilled. The store target is also used by the store.
        Op::CheckNoAlias => plain.with_anywhere(0),
        Op::CheckIdentityComparable => plain,
        Op::CheckString | Op::CheckObject | Op::CheckObjectOrNull => plain,
        // The function object.
        Op::CheckClosure { .. } => plain.with_temps(1),
        Op::LoadFunctionEnvironment { .. } | Op::CheckValue { .. } => plain,
        Op::EmptyToUndefined => LoweringInfo {
            in_place: InPlace::FirstInput,
            ..plain
        },
        Op::Typeof | Op::TypeofIs { .. } => plain,
        Op::CheckShape { .. } | Op::ShapeSwitch { .. } => plain.with_object_address(1),
        Op::CheckPrototypeChainValid { .. } => plain,
        // The object whose prototype comes next.
        Op::HasInPrototypeChain => plain.with_temps(1),
        Op::AssumeValid | Op::CheckInterrupt | Op::LoadGlobalBinding { .. } => plain,
        // The environment's binding values.
        Op::StoreGlobalBinding { .. } => plain.with_immediate(0).with_temps(1),
        // The object's property storage, then the accessor.
        Op::CheckAccessorFunction { .. } => plain.with_object_address(1).with_temps(1),
        Op::LoadDirectGetter { .. } => plain.with_temps(1),
        Op::ProbeDirectIndexedGetter { .. } => plain.with_temps(2),
        Op::LoadAccessorFunction { .. } | Op::LoadNamed { .. } => plain.with_object_address(1),
        // The object's property storage.
        Op::AddNamed { .. } | Op::StoreNamed { .. } => plain.with_immediate(1).with_object_address(2).with_temps(1),
        Op::Jump { .. } => plain,
        Op::Branch { condition, .. } => branch_lowering_info(*condition, plain),
        Op::BranchOnPc { .. } | Op::Int32Switch { .. } => plain,
        Op::Return => LoweringInfo {
            inputs: InputConstraints::all(InputConstraint::Fixed(FixedRegister::Return), 1),
            ..plain
        },
        Op::Exit { .. } | Op::Unreachable => plain,
        // NB: Slow path calls read their operands from where they are.
        Op::CallSlowPath {
            saves_registers,
            opcode,
            ..
        } => {
            let info = LoweringInfo {
                inputs: InputConstraints::all(InputConstraint::Anywhere, node.inputs.len()),
                // NB: A call's value is moved into the return register once its
                //     slow path continued, where a conditional jump's control
                //     word is.
                output: if !saves_registers && node.repr.is_some() {
                    OutputConstraint::Return
                } else {
                    plain.output
                },
                uses_saves_area: true,
                publishes_frames: true,
                may_leave_from_inlined_callee: true,
                record: slow_path_record(*opcode, true),
                ..plain
            };
            if *saves_registers {
                LoweringInfo {
                    clobbers: Clobbers::Unsaved,
                    ..info
                }
            } else {
                info
            }
        }
        Op::UnboxInt32
        | Op::Int32Abs
        | Op::Int32CountLeadingZeros
        | Op::Int32Min
        | Op::Int32Max
        | Op::Uint32Min
        | Op::Int32ToFloat64 => plain,
        Op::BoolToInt32 => LoweringInfo {
            in_place: InPlace::FirstInput,
            ..plain
        },
        // NB: Rounding reads its input after writing its output.
        Op::UnboxDouble
        | Op::BoxFloat64
        | Op::Float64Unary {
            op: Float64UnaryOp::Round,
        } => plain,
        // OPTIMIZATION: The SSE instructions of x86 write their result over their first operand, which then needs no
        //     copy where it dies. Those of commutative operations may take the operands in any order.
        Op::Float64Binary {
            op: BinaryOp::Add | BinaryOp::Mul,
        } => LoweringInfo {
            in_place: InPlace::EitherInput,
            ..plain
        },
        Op::Float64Unary { .. } | Op::Float64Binary { .. } => LoweringInfo {
            in_place: InPlace::FirstInput,
            ..plain
        },
        Op::Float64Min | Op::Float64Max => LoweringInfo {
            in_place: InPlace::EitherInput,
            ..plain
        },
        Op::CallFloat64Function { .. } | Op::Float64Compare { .. } => plain,
        Op::Float64ToInt32 | Op::Float64ToUint8Clamped | Op::CheckFloat64Int32 => plain,
        Op::Uint32ToFloat64 | Op::StringAddress | Op::StringLength | Op::LoadStringCodeUnit => plain,
        // A wide string can need the first unit and its address at once.
        Op::LoadStringCodePoint => plain.with_temps(1),
        Op::SingleCharacterString => plain,
        Op::SameValue => plain.with_temps(1).saving_registers(),
        Op::StrictlyEquals { .. } | Op::StringOrder => plain.saving_registers(),
        // Both string addresses, then their storage words.
        Op::StringEqualsValue { short_string, .. } if *short_string != 0 => plain.with_temps(1).saving_registers(),
        Op::StringsEqual { .. } | Op::StringEqualsValue { .. } => plain.with_temps(2).saving_registers(),
        // The new rope string, its length and a temp.
        Op::ConcatenateStrings { .. } => plain.with_temps(3).saving_registers(),
        Op::IntegerToString => plain,
        Op::CheckAppendableArray => plain,
        Op::LoadElementsLength => plain,
        // The object's elements.
        Op::LoadElementsCapacity => plain,
        Op::PopElement => plain.with_temps(1),
        Op::AppendElement => plain.with_immediate(2).with_temps(1),
        Op::CallArrayPush | Op::CallStoreIndexedElement | Op::OpenArrayIteration => plain.saving_registers(),
        // The receiver, its shape or an object of its prototype chain, and the keys.
        Op::OpenPropertyIteration => plain.with_temps(3).saving_registers(),
        Op::LoadArrayIteratorArray | Op::LoadArrayIteratorIndex => plain,
        Op::StoreArrayIteratorIndex | Op::FinishArrayIterator => plain,
        Op::LoadPropertyIteratorKeyCount | Op::LoadPropertyIteratorKey => plain,
        // NB: The output comes from where the slow path call left it.
        Op::SlowPathOutput { .. } => LoweringInfo {
            inputs: InputConstraints::all(InputConstraint::Anywhere, 1),
            ..plain
        },
        // The object, its shape and the cache entry.
        Op::ProbePropertyCache { .. } | Op::ProbeKeyedCache { .. } => plain.with_temps(3),
        // The object, its shape, the cache entry and the named property storage of property additions.
        Op::ProbePropertyStore { .. } | Op::ProbeKeyedStore { .. } | Op::ProbeFieldDefinition { .. } => {
            plain.with_temps(4).saving_registers()
        }
        // The cache, the global declarative environment, the global object
        // and a temp.
        Op::ProbeGlobalCache { .. } | Op::ProbeGlobalStore { .. } => plain.with_temps(4),
        // The object or its elements, and the keyed cache's registers.
        Op::ProbeHasProperty { .. } => plain.with_temps(3).saving_registers(),
    }
}

/// Whether the lowering of `op` leaves zeros in the high 32 bits of its `Repr::Int32` output. Code generation clears
/// them after the other ones, and has the code check these where it verifies the lowerings.
/// NB: Element accesses use int32 values as 64-bit indices, so an op belongs here only if the last instruction that
///     writes its output is a 32-bit one on every path (which all of them are whose names in the macro assembler end in
///     32, and the loads of up to 32 bits).
pub(super) fn zero_extends_int32_output(op: &Op) -> bool {
    matches!(
        op,
        Op::AppendElement
            | Op::ArgumentCount
            | Op::BoolToInt32
            | Op::CheckFloat64Int32
            | Op::CheckInt32
            | Op::Float64ToInt32
            | Op::Int32Binary { .. }
            | Op::Int32Max
            | Op::Int32Min
            | Op::Int32WrappingBinary { .. }
            | Op::LoadElementAt { .. }
            | Op::LoadElementsCapacity
            | Op::LoadElementsLength
            | Op::LoadStringCodeUnit
            | Op::LoadStringCodePoint
            | Op::LoadTypedArrayLength
            | Op::StringLength
            | Op::Uint32Min
            | Op::UnboxInt32
    )
}

/// What a branch on `condition` needs, beyond `plain`.
#[inline(always)]
fn branch_lowering_info(condition: BranchCondition, plain: LoweringInfo) -> LoweringInfo {
    match condition {
        BranchCondition::Truthy
        | BranchCondition::Bool
        | BranchCondition::IdentityComparable
        | BranchCondition::Nullish
        | BranchCondition::Undefined
        | BranchCondition::Object
        | BranchCondition::NonNegativeInt32
        | BranchCondition::ElementsKind(_)
        | BranchCondition::IndexInBounds
        | BranchCondition::IndexInBothBounds
        | BranchCondition::PlainNamedObject(_)
        | BranchCondition::MagicalLength
        | BranchCondition::Extensible
        | BranchCondition::OrdinaryIsExtensible
        | BranchCondition::ArrayIterator(_)
        | BranchCondition::ProxyObject
        | BranchCondition::DataView
        | BranchCondition::TypedArray
        | BranchCondition::HoldsValidWatchpointSet
        | BranchCondition::Shape(_)
        | BranchCondition::Float64(_)
        | BranchCondition::Int32Value
        | BranchCondition::Int32Payload
        | BranchCondition::Int32OrBoolean
        | BranchCondition::Double
        | BranchCondition::String
        | BranchCondition::HtmlDdaObject => plain,
        // NB: Comparisons take a constant right-hand side as an immediate.
        BranchCondition::Int32(_) | BranchCondition::Int32Test { .. } => plain.with_immediate(1),
        BranchCondition::TaggedEquals { .. } => plain.with_anywhere(1),
        // The address of the object.
        BranchCondition::Date => plain.with_temps(1),
        BranchCondition::HoleFillableArray => plain,
        // The object's prototypes.
        BranchCondition::NoInheritedElements => plain.with_temps(1),
        // The object's shape.
        BranchCondition::ArrayWithRealmArrayPrototypeAndNoNamedProperties => plain.with_temps(1),
        // The function object.
        BranchCondition::Builtin(_) => plain.with_temps(1),
        BranchCondition::Accessor { getter: None } => plain,
        // The accessor.
        BranchCondition::Accessor { getter: Some(_) } => plain.with_temps(1),
        // The object's shape or number of elements.
        BranchCondition::PropertyIteratorCacheValid => plain.with_temps(1),
    }
}

/// The part of the operand record the slow path of `opcode` uses, called by a `CallSlowPath` node (`on_values`) or a
/// `Generic` one.
fn slow_path_record(opcode: crate::bytecode::OpCode, on_values: bool) -> Record {
    match slow_path_call(opcode) {
        Some(SlowPathCall::Record) => Record::SlowPathOperands,
        // NB: Binary slow paths called on values write their result into the record.
        Some(SlowPathCall::BinaryValues) if on_values => Record::Bytes(8),
        Some(SlowPathCall::JitCall) if on_values && opcode == crate::bytecode::OpCode::Call => Record::CallArguments,
        Some(SlowPathCall::BinaryValues | SlowPathCall::JumpValues | SlowPathCall::JitCall) | None => Record::None,
    }
}

impl<'a, M: PortableMacroAssembler> Codegen<'a, '_, M> {
    /// Temp `index` of `node`, which its lowering declares (see `LoweringInfo::temps`). Lowerings take every temp
    /// they declare through this, even on paths that do not use it, so that the declarations can be checked.
    pub(super) fn temp(&self, node: NodeId, index: usize) -> Gpr {
        let requested = &self.requested_temps[node.index()];
        requested.set(requested.get().max(index as u8 + 1));
        Gpr(self.allocation.node(node).temps[index])
    }

    /// Notes that the code being emitted uses the saves area.
    pub(super) fn note_saves_area_use(&self) {
        if self.verify
            && let Some(node) = self.emitting
            && !self.uses_saves_area(node)
        {
            self.undeclared_saves_area_uses.borrow_mut().push(node);
        }
    }

    /// Checks that the lowering of every node took exactly the temps it declares, and that only nodes that declare
    /// it used the saves area, whose size depends on that.
    pub(super) fn verify_lowerings(&self) -> Result<(), DebugText<'a>> {
        let mut errors = DebugText::new_in(self.work);
        let mut report = |error: core::fmt::Arguments<'_>| {
            if !errors.is_empty() {
                errors.push('\n');
            }
            errors.write_fmt(error);
        };
        for block in 0..self.graph.blocks.len() {
            for node in self.graph.block_nodes(BlockId::from_index(block)) {
                let declared = lowering_info(self.graph.node(node)).temps;
                let requested = self.requested_temps[node.index()].get();
                if requested != declared {
                    report(format_args!(
                        "v{} ({}) takes {requested} temps, but declares {declared}",
                        node.0,
                        self.graph.node(node).op.name()
                    ));
                }
            }
        }
        let mut previous = None;
        for node in self.undeclared_saves_area_uses.borrow().iter().copied() {
            if previous == Some(node) {
                continue;
            }
            previous = Some(node);
            report(format_args!(
                "v{} ({}) uses the saves area, but does not declare it",
                node.0,
                self.graph.node(node).op.name()
            ));
        }
        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }
}
