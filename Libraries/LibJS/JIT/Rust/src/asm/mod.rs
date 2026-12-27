/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Machine code assemblers for x86-64 and AArch64, plus the portable
//! `MacroAssembler` that codegen targets.
//!
//! Both encoders are always compiled (they only produce bytes), so their tests
//! run on any host. `MacroAssembler` is the one for the host architecture.

pub mod aarch64;
pub mod buffer;
mod constant_pool;
mod macro_assembler;
pub mod relocation;
pub mod stack_probes;
pub mod x86_64;

pub use buffer::AsmError;
pub use buffer::Label;
pub use macro_assembler::AtomicOperation;
pub use macro_assembler::JumpPatch;
pub use macro_assembler::MachineFrame;
pub use macro_assembler::NoCells;
pub use macro_assembler::PortableMacroAssembler;

// NB: The macro assembler of a target, at any lifetime, stands for the target (see `PortableMacroAssembler::In`).
#[cfg(target_arch = "aarch64")]
pub type MacroAssembler = aarch64::MacroAssembler<'static>;
#[cfg(target_arch = "x86_64")]
pub type MacroAssembler = x86_64::MacroAssembler<'static>;

pub mod disassembler;
#[cfg(all(test, target_arch = "x86_64"))]
pub(crate) mod executable_code;
#[cfg(all(test, target_arch = "x86_64"))]
mod execution_tests;
#[cfg(test)]
mod tests;

/// A column for the code that a test assembles.
#[cfg(test)]
pub(crate) fn test_code() -> ak::Column<u8> {
    ak::Column::new(1 << 24, c"test code")
}

/// A zone for the labels and the fixups of an assembler in a test.
#[cfg(test)]
pub(crate) fn test_work() -> ak::Zone {
    ak::Zone::new(1 << 30, c"test")
}

/// The instruction set an assembler emits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Architecture {
    X86_64,
    AArch64,
}

/// A general purpose register, by its hardware encoding.
///
/// On AArch64, encoding 31 means either the stack pointer or the zero register
/// depending on the instruction; the encoders document which. In the
/// `MacroAssembler` layer it always means the stack pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Gpr(pub u8);

/// A floating point / vector register, by its hardware encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Fpr(pub u8);

macro_rules! register_set {
    ($name:ident, $register:ident) => {
        /// A set of registers, as a bit mask over their encodings.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
        pub struct $name(pub u32);

        impl $name {
            pub const EMPTY: Self = Self(0);

            pub const fn of(registers: &[$register]) -> Self {
                let mut bits = 0;
                let mut i = 0;
                while i < registers.len() {
                    bits |= 1 << registers[i].0;
                    i += 1;
                }
                Self(bits)
            }

            pub const fn contains(self, register: $register) -> bool {
                self.0 & (1 << register.0) != 0
            }

            pub const fn with(self, register: $register) -> Self {
                Self(self.0 | (1 << register.0))
            }

            pub const fn without(self, register: $register) -> Self {
                Self(self.0 & !(1 << register.0))
            }

            pub const fn union(self, other: Self) -> Self {
                Self(self.0 | other.0)
            }

            pub const fn intersection(self, other: Self) -> Self {
                Self(self.0 & other.0)
            }

            pub const fn difference(self, other: Self) -> Self {
                Self(self.0 & !other.0)
            }

            pub const fn is_empty(self) -> bool {
                self.0 == 0
            }

            pub const fn len(self) -> usize {
                self.0.count_ones() as usize
            }

            /// The registers in ascending encoding order.
            pub fn iter(self) -> impl DoubleEndedIterator<Item = $register> + Clone {
                (0..32u8).filter(move |i| self.0 & (1 << i) != 0).map($register)
            }
        }
    };
}

register_set!(GprSet, Gpr);
register_set!(FprSet, Fpr);

/// The index scale of a memory operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scale {
    One = 0,
    Two = 1,
    Four = 2,
    Eight = 3,
}

impl Scale {
    pub const fn log2(self) -> u8 {
        self as u8
    }
}

/// The bits of its register that the index of a memory operand is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexWidth {
    /// The low 32 bits, zero-extended. x86-64 has no such operands.
    Low32,
    All64,
}

/// The scaled index of a memory operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Index {
    pub register: Gpr,
    pub width: IndexWidth,
    pub scale: Scale,
}

/// A portable memory operand: `[base + index * scale + displacement]`.
///
/// x86-64 encodes every `Address` directly, except the ones with a 32-bit index, which only
/// `PortableMacroAssembler::address_with_index32()` makes. AArch64 legalizes the ones it
/// cannot encode through a reserved scratch register.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Address {
    pub base: Gpr,
    pub index: Option<Index>,
    pub displacement: i32,
}

impl Address {
    pub const fn new(base: Gpr, displacement: i32) -> Self {
        Self {
            base,
            index: None,
            displacement,
        }
    }

    pub const fn indexed(base: Gpr, index: Gpr, scale: Scale, displacement: i32) -> Self {
        Self {
            base,
            index: Some(Index {
                register: index,
                width: IndexWidth::All64,
                scale,
            }),
            displacement,
        }
    }
}

/// Implemented only by the code that emits write barriers, for a type of its own.
pub trait WriteBarrier: Copy {}

/// An `Address` that instructions may store to, unlike others, which they only load from.
///
/// A minor collection finds the pointers from old cells to young ones by the cards that write barriers dirtied. So a
/// store needs a barrier unless it is one of these, each of which has its constructor:
/// - It goes outside the heap: `outside_heap()`.
/// - It stores into a field that never holds a cell: `without_cells()`.
/// - It stores into a cell that no collection has seen yet: `NewCell`.
///
/// Everything else goes through `codegen::barriers`, which alone has a `WriteBarrier` for `with_barrier()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreAddress {
    address: Address,
    /// For an address in a `NewCell`, where the code was when the cell was new.
    new_cell_position: Option<CodePosition>,
}

impl StoreAddress {
    /// Memory that is in no cell: the machine stack, execution contexts, the VM, the heap's own data, or the data of
    /// buffers.
    pub const fn outside_heap(address: Address) -> Self {
        Self {
            address,
            new_cell_position: None,
        }
    }

    /// A field of a cell which holds plain data, like a size, and never a cell.
    pub const fn without_cells(address: Address) -> Self {
        Self::outside_heap(address)
    }

    /// A slot whose write barrier the caller emits, or into which it stores no cell.
    pub const fn with_barrier(address: Address, _: impl WriteBarrier) -> Self {
        Self::outside_heap(address)
    }

    /// If code at `position` may store to the address.
    pub(crate) fn is_valid_at(&self, position: CodePosition) -> bool {
        self.new_cell_position.is_none_or(|new| new == position)
    }
}

impl core::ops::Deref for StoreAddress {
    type Target = Address;

    fn deref(&self) -> &Address {
        &self.address
    }
}

/// A place in the code as far as `NewCell` is concerned: the number of calls and of labels before it. Between two places
/// with the same numbers, the code runs from one to the other without a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CodePosition {
    pub calls: u32,
    pub labels: u32,
}

/// A cell that the code took off a free list and is initializing (see `PortableMacroAssembler::new_cell()`). It is
/// young until a collection, and only a call can start one. It counts as new up to the next call or label, as the code
/// after a label may also run after a call elsewhere (see `PortableMacroAssembler::bind_with_new_cell()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewCell {
    base: Gpr,
    position: CodePosition,
}

impl NewCell {
    pub(crate) const fn new(base: Gpr, position: CodePosition) -> Self {
        Self { base, position }
    }

    /// The cell at `after`, where the code only gets to without a call since `before`.
    pub(crate) fn moved_past_label(self, before: CodePosition, after: CodePosition) -> Self {
        if self.position == before {
            Self {
                position: after,
                ..self
            }
        } else {
            self
        }
    }

    /// The bytes at `displacement` in the cell.
    pub const fn at(self, displacement: i32) -> StoreAddress {
        self.at_address(Address::new(self.base, displacement))
    }

    /// The element `index` of the array at `displacement` in the cell.
    pub const fn at_index(self, index: Gpr, scale: Scale, displacement: i32) -> StoreAddress {
        self.at_address(Address::indexed(self.base, index, scale, displacement))
    }

    /// The same cell, for code that has an address inside of it in `cursor`.
    pub const fn through(self, cursor: Gpr) -> Self {
        Self { base: cursor, ..self }
    }

    const fn at_address(self, address: Address) -> StoreAddress {
        StoreAddress {
            address,
            new_cell_position: Some(self.position),
        }
    }
}

/// Operand width of an integer instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Width {
    W32,
    W64,
}

impl Width {
    pub const fn bits(self) -> u32 {
        match self {
            Width::W32 => 32,
            Width::W64 => 64,
        }
    }
}

/// A portable integer condition, evaluated on the flags set by a compare
/// (`lhs` against `rhs`), a test (`value & mask`), or an arithmetic operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Condition {
    Equal,
    NotEqual,
    /// Signed comparisons.
    LessThan,
    LessThanOrEqual,
    GreaterThan,
    GreaterThanOrEqual,
    /// Unsigned comparisons.
    Below,
    BelowOrEqual,
    Above,
    AboveOrEqual,
    /// The result is zero / not zero. Same flags as `Equal` / `NotEqual`.
    Zero,
    NonZero,
    /// The sign bit of the result is set / clear.
    Negative,
    PositiveOrZero,
}

impl Condition {
    pub const fn invert(self) -> Self {
        match self {
            Condition::Equal => Condition::NotEqual,
            Condition::NotEqual => Condition::Equal,
            Condition::LessThan => Condition::GreaterThanOrEqual,
            Condition::LessThanOrEqual => Condition::GreaterThan,
            Condition::GreaterThan => Condition::LessThanOrEqual,
            Condition::GreaterThanOrEqual => Condition::LessThan,
            Condition::Below => Condition::AboveOrEqual,
            Condition::BelowOrEqual => Condition::Above,
            Condition::Above => Condition::BelowOrEqual,
            Condition::AboveOrEqual => Condition::Below,
            Condition::Zero => Condition::NonZero,
            Condition::NonZero => Condition::Zero,
            Condition::Negative => Condition::PositiveOrZero,
            Condition::PositiveOrZero => Condition::Negative,
        }
    }
}

/// A portable condition on the result of comparing two doubles. The plain
/// variants are false when either operand is NaN ("unordered"); the
/// `OrUnordered` variants are true in that case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoubleCondition {
    Equal,
    NotEqual,
    LessThan,
    LessThanOrEqual,
    GreaterThan,
    GreaterThanOrEqual,
    EqualOrUnordered,
    NotEqualOrUnordered,
    LessThanOrUnordered,
    LessThanOrEqualOrUnordered,
    GreaterThanOrUnordered,
    GreaterThanOrEqualOrUnordered,
    Ordered,
    Unordered,
}

impl DoubleCondition {
    pub const fn invert(self) -> Self {
        match self {
            DoubleCondition::Equal => DoubleCondition::NotEqualOrUnordered,
            DoubleCondition::NotEqual => DoubleCondition::EqualOrUnordered,
            DoubleCondition::LessThan => DoubleCondition::GreaterThanOrEqualOrUnordered,
            DoubleCondition::LessThanOrEqual => DoubleCondition::GreaterThanOrUnordered,
            DoubleCondition::GreaterThan => DoubleCondition::LessThanOrEqualOrUnordered,
            DoubleCondition::GreaterThanOrEqual => DoubleCondition::LessThanOrUnordered,
            DoubleCondition::EqualOrUnordered => DoubleCondition::NotEqual,
            DoubleCondition::NotEqualOrUnordered => DoubleCondition::Equal,
            DoubleCondition::LessThanOrUnordered => DoubleCondition::GreaterThanOrEqual,
            DoubleCondition::LessThanOrEqualOrUnordered => DoubleCondition::GreaterThan,
            DoubleCondition::GreaterThanOrUnordered => DoubleCondition::LessThanOrEqual,
            DoubleCondition::GreaterThanOrEqualOrUnordered => DoubleCondition::LessThan,
            DoubleCondition::Ordered => DoubleCondition::Unordered,
            DoubleCondition::Unordered => DoubleCondition::Ordered,
        }
    }

    /// Evaluates the condition in Rust, for tests and constant folding.
    pub fn evaluate(self, lhs: f64, rhs: f64) -> bool {
        let unordered = lhs.is_nan() || rhs.is_nan();
        match self {
            DoubleCondition::Equal => lhs == rhs,
            DoubleCondition::NotEqual => !unordered && lhs != rhs,
            DoubleCondition::LessThan => lhs < rhs,
            DoubleCondition::LessThanOrEqual => lhs <= rhs,
            DoubleCondition::GreaterThan => lhs > rhs,
            DoubleCondition::GreaterThanOrEqual => lhs >= rhs,
            DoubleCondition::EqualOrUnordered => unordered || lhs == rhs,
            DoubleCondition::NotEqualOrUnordered => lhs != rhs,
            DoubleCondition::LessThanOrUnordered => unordered || lhs < rhs,
            DoubleCondition::LessThanOrEqualOrUnordered => unordered || lhs <= rhs,
            DoubleCondition::GreaterThanOrUnordered => unordered || lhs > rhs,
            DoubleCondition::GreaterThanOrEqualOrUnordered => unordered || lhs >= rhs,
            DoubleCondition::Ordered => !unordered,
            DoubleCondition::Unordered => unordered,
        }
    }
}
