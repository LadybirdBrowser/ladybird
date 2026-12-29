/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The portable interface codegen targets, implemented by
//! `x86_64::MacroAssembler` and `aarch64::MacroAssembler`.

use super::Address;
use super::Architecture;
use super::AsmError;
use super::Condition;
use super::DoubleCondition;
use super::Fpr;
use super::FprSet;
use super::Gpr;
use super::GprSet;
use super::Label;
use super::NewCell;
use super::Scale;
use super::StoreAddress;
use super::relocation::CellConstant;
use super::relocation::CompressedCell;
use super::relocation::EmbeddedCells;
use super::relocation::RelocationKind;
use ak::Column;
use ak::Zone;

/// The read-modify-writes of `PortableMacroAssembler::atomic_rmw32()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtomicOperation {
    Add,
    Sub,
    And,
    Or,
    Xor,
    Exchange,
}

/// The stack frame a JIT function sets up in its prologue.
///
/// After the prologue the stack pointer is 16-byte aligned and points at the
/// locals area `[sp, sp + locals_size)`. Above it are the saved registers,
/// the frame pointer / return address pair, and the caller's frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MachineFrame {
    /// Saved in the prologue, restored in the epilogue. Never includes the
    /// stack pointer, frame pointer or link register, which are always saved.
    pub saved_gprs: GprSet,
    pub saved_fprs: FprSet,
    /// Bytes of locals (spill slots), rounded up to keep the stack aligned.
    pub locals_size: u32,
    /// Distance from the stack pointer after the prologue to the stack
    /// pointer at the call into this function, where stack-passed
    /// arguments start.
    pub caller_stack_offset: u32,
}

impl MachineFrame {
    /// The address of a local at `offset` within the locals area.
    pub fn local(&self, stack_pointer: Gpr, offset: u32) -> Address {
        assert!(offset < self.locals_size, "local offset out of range");
        Address::new(stack_pointer, offset as i32)
    }
}

/// Where code that may embed no cells holds cells (see `PortableMacroAssembler::finish()`): it notes whether there are
/// any, so that the code fails to compile then.
#[derive(Debug, Default)]
pub struct NoCells {
    pub held: bool,
}

impl Extend<(u32, RelocationKind)> for NoCells {
    fn extend<I: IntoIterator<Item = (u32, RelocationKind)>>(&mut self, cells: I) {
        self.held |= cells.into_iter().next().is_some();
    }
}

/// The bytes of a jump that replace the no-ops of `PortableMacroAssembler::patchable_nop()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JumpPatch {
    bytes: [u8; JumpPatch::MAX_LENGTH],
    length: u8,
}

impl JumpPatch {
    /// The most bytes a jump patch has.
    pub const MAX_LENGTH: usize = 8;

    pub fn new(bytes: &[u8]) -> Self {
        let mut patch = Self {
            bytes: [0; Self::MAX_LENGTH],
            length: bytes.len() as u8,
        };
        patch.bytes[..bytes.len()].copy_from_slice(bytes);
        patch
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..usize::from(self.length)]
    }
}

/// Operations codegen can use on every architecture.
///
/// A macro assembler type stands for its target at any lifetime: `In<'a>` is the one that writes code into memory
/// that lives for `'a`, which `new()` makes.
///
/// Conventions:
/// - Three-operand forms: `dst` may alias any source.
/// - 32-bit integer operations zero-extend their result into 64 bits.
/// - Moves of immediates never change the flags.
/// - Reserved scratch registers (`SCRATCH_GPRS`, `SCRATCH_FPRS`) are clobbered
///   by any operation and must never be passed as operands.
/// - Shifts by a register amount use the amount modulo the operand width.
/// - On a taken overflow branch, `dst` holds an unspecified value; the source
///   operands are intact unless they alias `dst`.
pub trait PortableMacroAssembler: Sized {
    const ARCHITECTURE: Architecture;
    /// Integer argument registers, in order.
    const ARGUMENT_GPRS: &'static [Gpr];
    /// Floating point argument registers, in order.
    const ARGUMENT_FPRS: &'static [Fpr];
    /// The two integer return registers (`JitResult { value, status }`).
    const RETURN_GPRS: [Gpr; 2];
    const CALLEE_SAVED_GPRS: GprSet;
    const CALLEE_SAVED_FPRS: FprSet;
    const CALLER_SAVED_GPRS: GprSet;
    const CALLER_SAVED_FPRS: FprSet;
    /// Reserved for the macro assembler; never handed to the allocator.
    const SCRATCH_GPRS: GprSet;
    const SCRATCH_FPRS: FprSet;
    /// What the register allocator may use.
    const ALLOCATABLE_GPRS: GprSet;
    const ALLOCATABLE_FPRS: FprSet;
    const STACK_POINTER: Gpr;
    const FRAME_POINTER: Gpr;

    /// The register that must hold a shift count, if the target requires one.
    fn shift_amount_gpr() -> Option<Gpr> {
        None
    }

    /// The macro assembler of the same target that writes into memory that lives for `'a`.
    type In<'a>: PortableMacroAssembler;

    /// A macro assembler that writes its code into `code`, in place of what it holds, and keeps its labels and
    /// constants in `work`.
    fn new<'a>(code: &'a mut Column<u8>, work: &'a Zone) -> Self::In<'a>;
    fn offset(&self) -> usize;
    fn new_label(&mut self) -> Label;
    fn bind(&mut self, label: Label);
    fn label_offset(&self, label: Label) -> Option<usize>;
    /// Emits no-ops that a jump can replace once the code is installed (see
    /// `jump_patch()`), and returns their offset.
    fn patchable_nop(&mut self) -> usize;
    /// The bytes of a jump from offset `from` to offset `to` of the same
    /// code, which replace the no-ops `patchable_nop()` emitted at `from`.
    fn jump_patch(from: usize, to: usize) -> JumpPatch;
    /// Completes the code in the column of `new()`, adds to `cells` where the code holds the cells of the operations
    /// that take one (see `crate::relocation`), and how, and returns the offset where the instructions end and the
    /// data they load (a constant pool) begins. Fails if a referenced label is unbound, a branch does not reach, or the
    /// code holds a cell as plain bits (see `forbid_untyped_cells()`).
    fn finish(self, cells: &mut impl Extend<(u32, RelocationKind)>) -> Result<usize, AsmError>;
    /// Has `finish()` fail if a 64-bit immediate of an operation that takes plain bits is one of `cells`, as an address
    /// or as a value: the runtime would not patch it when the cell moves. Such an immediate is almost always a cell
    /// passed as plain bits by mistake, and failing the compile is safe in either case. (`CellId` and `CompressedCell`
    /// keep their bits private, so only tagged constants, which are plain `u64` values, can get here.)
    fn forbid_untyped_cells(&mut self, cells: &EmbeddedCells<'_>);

    /// The cell with its address in `base`, which the code just took off a free list or got from an allocating call:
    /// stores into it take no write barrier up to the next call or label. `finish()` fails if there is one after that.
    /// NB: An allocating call may have made the cell old already, by collecting garbage at its end. So the code may
    ///     only store cells into it that were live during the call, which are old then too.
    fn new_cell(&mut self, base: Gpr) -> NewCell;
    /// Binds a label in the code that initializes `cell`, which stays new: every jump to the label comes from after the
    /// code took the cell, and with no call in between.
    fn bind_with_new_cell(&mut self, label: Label, cell: &mut NewCell);

    /// A guaranteed trap for code that must never run.
    fn unreachable(&mut self);

    // Moves.
    fn move64(&mut self, dst: Gpr, src: Gpr);
    /// Copies the low 32 bits and zero-extends.
    fn move32(&mut self, dst: Gpr, src: Gpr);
    fn move_imm64(&mut self, dst: Gpr, imm: u64);
    /// Moves `cell`, which the code holds where `finish()` lists it.
    fn move_cell(&mut self, dst: Gpr, cell: CellConstant);
    /// Zero-extends.
    fn move_imm32(&mut self, dst: Gpr, imm: u32);
    fn sign_extend32_to_64(&mut self, dst: Gpr, src: Gpr);

    // Memory.
    fn load8(&mut self, dst: Gpr, address: &Address);
    /// Extends the sign to 32 bits, and those with zeros.
    fn load8_sign_extend(&mut self, dst: Gpr, address: &Address);
    fn load16(&mut self, dst: Gpr, address: &Address);
    /// Extends the sign to 32 bits, and those with zeros.
    fn load16_sign_extend(&mut self, dst: Gpr, address: &Address);
    fn load32(&mut self, dst: Gpr, address: &Address);
    fn load64(&mut self, dst: Gpr, address: &Address);
    fn store8(&mut self, address: &StoreAddress, src: Gpr);
    fn store16(&mut self, address: &StoreAddress, src: Gpr);
    fn store32(&mut self, address: &StoreAddress, src: Gpr);
    fn store64(&mut self, address: &StoreAddress, src: Gpr);
    fn store_imm8(&mut self, address: &StoreAddress, imm: u8);
    /// Stores `imm` to byte `index` of the table at the absolute address `table`, which is not in a cell.
    fn store_imm8_in_table(&mut self, table: u64, index: Gpr, imm: u8);
    fn store_imm16(&mut self, address: &StoreAddress, imm: u16);
    fn store_imm32(&mut self, address: &StoreAddress, imm: u32);
    fn store_imm64(&mut self, address: &StoreAddress, imm: u64);
    /// Stores `compressed`, the compressed pointer of a cell, which the code holds where `finish()` lists it.
    fn store_cell32(&mut self, address: &StoreAddress, compressed: CompressedCell);
    /// Stores `cell`, which the code holds where `finish()` lists it.
    fn store_cell64(&mut self, address: &StoreAddress, cell: CellConstant);
    /// Loads the 16 bytes of `imm` (little-endian) into all of `dst`, from
    /// the constant pool.
    fn load_imm128(&mut self, dst: Fpr, imm: u128);
    /// Stores all 16 bytes of `src` at `address`.
    fn store128(&mut self, address: &StoreAddress, src: Fpr);
    /// Stores the 64-bit sum of `lhs` and `rhs` at `address`.
    fn store_sum64(&mut self, address: &StoreAddress, lhs: Gpr, rhs: Gpr);
    /// Adds `imm` to the 32-bit value at `address`.
    fn add32_to_memory_imm(&mut self, address: &StoreAddress, imm: i32);
    /// Adds `imm` to the 64-bit value at `address`.
    fn add64_to_memory_imm(&mut self, address: &StoreAddress, imm: i32);
    /// `[base + index * scale + displacement]` for the low 32 bits of `index`, zero-extended. Clobbers `temp`, which may
    /// be `index` but not `base`, if the machine has no such operands. The address is good until `index` or `temp`
    /// changes.
    fn address_with_index32(&mut self, base: Gpr, index: Gpr, temp: Gpr, scale: Scale, displacement: i32) -> Address;
    /// `[base + index * scale + displacement]` for `index`, whose high 32 bits are zero (like those of every value of
    /// `Repr::Int32`). Targets whose machines can ignore these bits do.
    fn address_with_extended_index32(base: Gpr, index: Gpr, scale: Scale, displacement: i32) -> Address;
    /// The address `address`, for several accesses at displacements around it. Without its index, which the code adds to
    /// the base in `temp` (which may be either of them), if the machine has no operands with an index and a
    /// displacement. The address is good until `temp` or a register of `address` changes.
    fn address_for_displacements(&mut self, address: &Address, temp: Gpr) -> Address;
    fn load_effective_address(&mut self, dst: Gpr, address: &Address);
    fn load_double(&mut self, dst: Fpr, address: &Address);
    fn store_double(&mut self, address: &StoreAddress, src: Fpr);
    /// Loads a float and widens it to a double.
    fn load_float_as_double(&mut self, dst: Fpr, address: &Address);
    /// Rounds a double to a float and stores it.
    fn store_double_as_float(&mut self, address: &StoreAddress, src: Fpr);

    // Integer arithmetic and logic.
    fn add32(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr);
    fn add32_imm(&mut self, dst: Gpr, lhs: Gpr, imm: i32);
    fn add64(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr);
    fn add64_imm(&mut self, dst: Gpr, lhs: Gpr, imm: i64);
    fn sub32(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr);
    fn sub32_imm(&mut self, dst: Gpr, lhs: Gpr, imm: i32);
    fn sub64(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr);
    fn sub64_imm(&mut self, dst: Gpr, lhs: Gpr, imm: i64);
    fn and32(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr);
    fn and32_imm(&mut self, dst: Gpr, lhs: Gpr, imm: u32);
    fn and64_imm(&mut self, dst: Gpr, lhs: Gpr, imm: u64);
    fn or32(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr);
    fn or32_imm(&mut self, dst: Gpr, lhs: Gpr, imm: u32);
    fn or64(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr);
    fn or64_imm(&mut self, dst: Gpr, lhs: Gpr, imm: u64);
    /// `dst` = `high`, with the bits of `value` that are set in `low_mask`, none of which `high` has.
    fn replace_high_bits64(&mut self, dst: Gpr, value: Gpr, low_mask: u64, high: u64) {
        assert_eq!(high & low_mask, 0);
        self.and64_imm(dst, value, low_mask);
        self.or64_imm(dst, dst, high);
    }
    fn xor32(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr);
    fn xor32_imm(&mut self, dst: Gpr, lhs: Gpr, imm: u32);
    fn xor64(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr);
    fn xor64_imm(&mut self, dst: Gpr, lhs: Gpr, imm: u64);
    /// Like `xor64_imm()`, for a `src` below 2^48, as addresses are.
    fn xor64_imm_of_u48(&mut self, dst: Gpr, src: Gpr, imm: u64) {
        self.xor64_imm(dst, src, imm);
    }
    fn mul32(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr);
    fn mul32_imm(&mut self, dst: Gpr, lhs: Gpr, imm: u32);
    fn mul64(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr);
    fn neg32(&mut self, dst: Gpr, src: Gpr);
    /// The number of leading zero bits of the low 32 bits of `src`, 32 for
    /// zero.
    fn count_leading_zeros32(&mut self, dst: Gpr, src: Gpr);
    fn shl32(&mut self, dst: Gpr, src: Gpr, amount: Gpr);
    fn shl32_imm(&mut self, dst: Gpr, src: Gpr, amount: u8);
    fn shl64(&mut self, dst: Gpr, src: Gpr, amount: Gpr);
    fn shl64_imm(&mut self, dst: Gpr, src: Gpr, amount: u8);
    /// Logical (unsigned) right shift.
    fn shr32(&mut self, dst: Gpr, src: Gpr, amount: Gpr);
    fn shr32_imm(&mut self, dst: Gpr, src: Gpr, amount: u8);
    fn shr64_imm(&mut self, dst: Gpr, src: Gpr, amount: u8);
    /// Arithmetic (signed) right shift.
    fn sar32(&mut self, dst: Gpr, src: Gpr, amount: Gpr);
    fn sar32_imm(&mut self, dst: Gpr, src: Gpr, amount: u8);
    fn sar64_imm(&mut self, dst: Gpr, src: Gpr, amount: u8);
    /// `dst` = the low 32 bits of `src`, with `high` in the high 16 bits and zeros between them.
    fn zero_extend32_with_high16(&mut self, dst: Gpr, src: Gpr, high: u16) {
        self.move32(dst, src);
        self.or64_imm(dst, dst, u64::from(high) << 48);
    }
    /// `dst` = `src`, whose high 32 bits are zero, with `high` in the high 16 bits.
    fn set_high16(&mut self, dst: Gpr, src: Gpr, high: u16);
    /// Reverses the order of the 4 low bytes of `src`, zero-extending.
    fn byte_swap32(&mut self, dst: Gpr, src: Gpr);
    /// Reverses the order of the 8 bytes of `src`.
    fn byte_swap64(&mut self, dst: Gpr, src: Gpr);

    // Arithmetic that branches to `overflow` on signed overflow.
    fn branch_add32_overflow(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr, overflow: Label);
    fn branch_add32_imm_overflow(&mut self, dst: Gpr, lhs: Gpr, imm: i32, overflow: Label);
    fn branch_sub32_overflow(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr, overflow: Label);
    fn branch_sub32_imm_overflow(&mut self, dst: Gpr, lhs: Gpr, imm: i32, overflow: Label);
    fn branch_mul32_imm_overflow(&mut self, dst: Gpr, lhs: Gpr, imm: i32, overflow: Label);
    fn branch_mul32_overflow(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr, overflow: Label);

    // Compares, tests and branches.
    fn branch32(&mut self, condition: Condition, lhs: Gpr, rhs: Gpr, target: Label);
    /// Branches to `target` unless `value` is below both `first` and `second` as unsigned numbers.
    fn branch32_unless_below_both(&mut self, value: Gpr, first: Gpr, second: Gpr, target: Label);
    fn branch32_imm(&mut self, condition: Condition, lhs: Gpr, imm: i32, target: Label);
    fn branch64(&mut self, condition: Condition, lhs: Gpr, rhs: Gpr, target: Label);
    /// Branches to `target` if the stack pointer is below the 64-bit limit
    /// at `limit` (unsigned).
    fn branch_if_stack_pointer_below(&mut self, limit: &Address, target: Label);
    fn branch64_imm(&mut self, condition: Condition, lhs: Gpr, imm: i64, target: Label);
    /// Extracts the high 16 bits of `value` into `dst` for one or more
    /// calls to `branch_extracted_high16()`. The encoding is target-specific.
    fn extract_high16_for_compare(&mut self, dst: Gpr, value: Gpr) {
        self.sar64_imm(dst, value, 48);
    }

    /// Compares the result of `extract_high16_for_compare()` for equality or
    /// inequality with an immediate that fits in a byte as a signed number.
    fn branch_extracted_high16(&mut self, condition: Condition, extracted: Gpr, imm: u16, target: Label) {
        self.branch32_imm(condition, extracted, i32::from(imm.cast_signed()), target);
    }

    /// A single high word comparison. May clobber `temp`, which can be the value register.
    fn branch_high16(&mut self, condition: Condition, value: Gpr, imm: u16, temp: Gpr, target: Label) {
        self.extract_high16_for_compare(temp, value);
        self.branch_extracted_high16(condition, temp, imm, target);
    }

    /// Like `branch_high16()`, for the high 32 bits.
    fn branch_high32(&mut self, condition: Condition, value: Gpr, imm: u32, temp: Gpr, target: Label);
    /// Compares `lhs` with `cell`, which the code holds where `finish()` lists it.
    fn branch64_cell(&mut self, condition: Condition, lhs: Gpr, cell: CellConstant, target: Label);
    /// Compares the 32-bit value at `address` with `imm`.
    fn branch32_memory_imm(&mut self, condition: Condition, address: &Address, imm: i32, target: Label);
    /// Compares the 32-bit value at `address` with `compressed`, the compressed pointer of a cell, which the code holds
    /// where `finish()` lists it.
    fn branch32_memory_cell(
        &mut self,
        condition: Condition,
        address: &Address,
        compressed: CompressedCell,
        target: Label,
    );
    /// Compares `lhs` with `compressed`, the compressed pointer of a cell, which the code holds where `finish()` lists
    /// it.
    fn branch32_cell(&mut self, condition: Condition, lhs: Gpr, compressed: CompressedCell, target: Label);
    /// Branches if the masked byte at `address` is zero or nonzero.
    fn branch_test8_memory(&mut self, condition: Condition, address: &Address, mask: u8, target: Label);
    /// Branches if the masked 16-bit value at `address` is zero or nonzero.
    fn branch_test16_memory(&mut self, condition: Condition, address: &Address, mask: u16, target: Label);
    /// Compares the byte at `address`, zero-extended, with `imm`.
    fn branch8_memory_imm(&mut self, condition: Condition, address: &Address, imm: u8, target: Label);
    /// Compares the 16-bit value at `address`, zero-extended, with `imm`.
    fn branch16_memory_imm(&mut self, condition: Condition, address: &Address, imm: u16, target: Label);
    /// Compares the 32-bit value at `address` with `rhs`.
    fn branch32_memory(&mut self, condition: Condition, address: &Address, rhs: Gpr, target: Label);
    /// Compares the 64-bit value at `address` with `rhs`.
    fn branch64_memory(&mut self, condition: Condition, address: &Address, rhs: Gpr, target: Label);
    /// Compares the 64-bit value at `address` with `imm`.
    fn branch64_memory_imm(&mut self, condition: Condition, address: &Address, imm: i64, target: Label);
    /// Branches on `value & mask`; `condition` is one of Zero, NonZero,
    /// Negative or PositiveOrZero.
    fn branch_test32(&mut self, condition: Condition, value: Gpr, mask: u32, target: Label);
    fn branch_test32_register(&mut self, condition: Condition, value: Gpr, mask: Gpr, target: Label);
    fn branch_test64(&mut self, condition: Condition, value: Gpr, mask: u64, target: Label);
    /// Sets `dst` to 1 if `lhs condition rhs`, else 0.
    fn compare32_set(&mut self, condition: Condition, dst: Gpr, lhs: Gpr, rhs: Gpr);
    fn compare32_imm_set(&mut self, condition: Condition, dst: Gpr, lhs: Gpr, imm: i32);
    fn compare64_set(&mut self, condition: Condition, dst: Gpr, lhs: Gpr, rhs: Gpr);
    fn compare64_imm_set(&mut self, condition: Condition, dst: Gpr, lhs: Gpr, imm: i64);
    /// `dst = (lhs condition rhs) ? if_true : if_false`, comparing and
    /// selecting 32 bits.
    fn select32(&mut self, condition: Condition, lhs: Gpr, rhs: Gpr, dst: Gpr, if_true: Gpr, if_false: Gpr);

    // Control flow.
    /// Takes no code if `target` is bound right after it.
    fn jump(&mut self, target: Label);
    /// Jumps to the one of `targets` that `value`, a 32-bit integer, is the index of when counting from `first`, or to
    /// `otherwise` if there is none. The targets are in a table after the code.
    fn jump_through_table(&mut self, value: Gpr, first: i32, targets: &[Label], otherwise: Label);
    /// Jumps to `target`, whose code starts with `store_passed_index()` and gets `index` there, in a reserved scratch
    /// register.
    fn jump_passing_index(&mut self, index: u32, target: Label);
    /// Binds each of `labels` to code that does what `jump_passing_index()` does, with `first_index` for the first label
    /// and the indices after it for the others. Calls `bound` with the position of each label once it is bound. Takes
    /// less code than a `jump_passing_index()` for each. Only for code that has a frame.
    fn jumps_passing_indices(
        &mut self,
        labels: &[Label],
        first_index: u32,
        target: Label,
        bound: &mut dyn FnMut(&mut Self, usize),
    );
    /// Stores the 32-bit index of the `jump_passing_index()` that came here.
    fn store_passed_index(&mut self, address: &StoreAddress);
    fn call(&mut self, target: Label);
    fn call_register(&mut self, target: Gpr);
    /// Calls an absolute address (through a scratch register).
    fn call_absolute(&mut self, address: u64);
    /// Jumps to an absolute address (through a scratch register), with the return address of the caller where a call left
    /// it, so that the code there returns to the caller.
    fn jump_absolute(&mut self, address: u64);
    /// Calls the function at the address in `target` by the C calling convention of the host, with a pointer to two
    /// words of stack, which the function fills in, and then `argument`, and leaves the two words in `RETURN_GPRS`.
    /// `target` and `argument` are callee-saved registers.
    fn call_with_result_pointer(&mut self, target: Gpr, argument: Gpr) {
        let [pointer, second] = [Self::ARGUMENT_GPRS[0], Self::ARGUMENT_GPRS[1]];
        self.allocate_stack(16);
        self.load_effective_address(pointer, &Address::new(Self::STACK_POINTER, 0));
        self.move64(second, argument);
        self.call_register(target);
        self.load64(Self::RETURN_GPRS[1], &Address::new(Self::STACK_POINTER, 8));
        self.load64(Self::RETURN_GPRS[0], &Address::new(Self::STACK_POINTER, 0));
        self.add64_imm(Self::STACK_POINTER, Self::STACK_POINTER, 16);
    }
    fn ret(&mut self);

    // Doubles.
    fn move_double(&mut self, dst: Fpr, src: Fpr);
    fn move_double_imm(&mut self, dst: Fpr, value: f64);
    /// Bit-casts a GPR into a double register.
    fn move_gpr_to_double(&mut self, dst: Fpr, src: Gpr);
    /// Bit-casts a double register into a GPR.
    fn move_double_to_gpr(&mut self, dst: Gpr, src: Fpr);
    /// Widens the float whose bits are the low 32 bits of `src` to a
    /// double.
    fn move_float_bits_to_double(&mut self, dst: Fpr, src: Gpr);
    /// Rounds `src` to the nearest float, ties to even, and moves the bits of
    /// that float into `dst`, zero-extending.
    fn move_double_as_float_bits(&mut self, dst: Gpr, src: Fpr);
    fn add_double(&mut self, dst: Fpr, lhs: Fpr, rhs: Fpr);
    fn sub_double(&mut self, dst: Fpr, lhs: Fpr, rhs: Fpr);
    fn mul_double(&mut self, dst: Fpr, lhs: Fpr, rhs: Fpr);
    fn div_double(&mut self, dst: Fpr, lhs: Fpr, rhs: Fpr);
    /// `Math.min` of two doubles: NaN if either is, and -0 below +0.
    fn min_double(&mut self, dst: Fpr, lhs: Fpr, rhs: Fpr);
    /// `Math.max` of two doubles: NaN if either is, and +0 above -0.
    fn max_double(&mut self, dst: Fpr, lhs: Fpr, rhs: Fpr);
    fn sqrt_double(&mut self, dst: Fpr, src: Fpr);
    /// The largest integral double not above `src`.
    fn floor_double(&mut self, dst: Fpr, src: Fpr);
    /// The smallest integral double not below `src`.
    fn ceil_double(&mut self, dst: Fpr, src: Fpr);
    /// The integral part of `src`: the integral double nearest it toward zero.
    fn trunc_double(&mut self, dst: Fpr, src: Fpr);
    /// `src` rounded to the nearest float, ties to even, as a double.
    fn round_double_to_float(&mut self, dst: Fpr, src: Fpr);
    /// `src` rounded to the nearest half (IEEE 754 binary16), ties to even,
    /// as a double: infinity above the largest finite half.
    fn round_double_to_half(&mut self, dst: Fpr, src: Fpr);
    fn neg_double(&mut self, dst: Fpr, src: Fpr);
    fn abs_double(&mut self, dst: Fpr, src: Fpr);
    fn convert_int32_to_double(&mut self, dst: Fpr, src: Gpr);
    fn convert_int64_to_double(&mut self, dst: Fpr, src: Gpr);
    /// Converts `src` to an int32 if it is exactly representable as one, and
    /// branches to `fail` otherwise (fractions, NaN, out of range, and -0).
    fn branch_convert_double_to_int32(&mut self, dst: Gpr, src: Fpr, fail: Label) {
        self.branch_convert_double_to_int32_or_nan(dst, src, fail, fail);
    }
    /// Converts `src` to an int32, zero-extended to 64 bits, if it is exactly representable as one, and branches
    /// otherwise: to `nan` for NaN, and to `fail` for all others (fractions, out of range, and -0).
    fn branch_convert_double_to_int32_or_nan(&mut self, dst: Gpr, src: Fpr, fail: Label, nan: Label);
    /// Truncates toward zero. The result for NaN and out of range inputs is
    /// unspecified.
    fn truncate_double_to_int64(&mut self, dst: Gpr, src: Fpr);
    /// `dst` = ToInt32 of `src`. Branches to `large`, with anything in `dst`, for NaN and doubles out of the int64 range
    /// (and maybe for ones at its ends), unless the machine converts these too. Returns whether it may branch there.
    #[must_use]
    fn branch_double_to_int32_modular(&mut self, dst: Gpr, src: Fpr, large: Label) -> bool;
    fn branch_double(&mut self, condition: DoubleCondition, lhs: Fpr, rhs: Fpr, target: Label);
    fn compare_double_set(&mut self, condition: DoubleCondition, dst: Gpr, lhs: Fpr, rhs: Fpr);

    // Atomics, of naturally aligned locations of `size` bytes (1, 2 or 4), sequentially consistent with each other on
    // every target. They compute `address` into a scratch register, and give values back zero-extended.

    /// Loads the value at `address`.
    fn atomic_load32(&mut self, size: u32, dst: Gpr, address: &Address);
    /// Stores the low `size` bytes of `src` at `address`.
    fn atomic_store32(&mut self, size: u32, address: &StoreAddress, src: Gpr);
    /// Replaces the value at `address` by itself `op` the low `size` bytes of `operand` (by those bytes for
    /// `AtomicOperation::Exchange`), and gives the old value in `old`. `temp` may be part of `address` and is
    /// clobbered; `old` differs from every other register.
    fn atomic_rmw32(
        &mut self,
        op: AtomicOperation,
        size: u32,
        old: Gpr,
        address: &StoreAddress,
        operand: Gpr,
        temp: Gpr,
    );
    /// Stores the low `size` bytes of `replacement` at `address` if that holds the low `size` bytes of `expected`, and
    /// gives the old value in `old` either way. `temp` and `old` as for `atomic_rmw32()`.
    fn atomic_compare_exchange32(
        &mut self,
        size: u32,
        old: Gpr,
        address: &StoreAddress,
        expected: Gpr,
        replacement: Gpr,
        temp: Gpr,
    );
    /// Tells the processor that the code spins in a loop waiting for another thread, with the instruction
    /// `core::hint::spin_loop()` uses.
    fn spin_loop_hint(&mut self);

    // Frames.
    /// Computes the frame for saving `saved_gprs`/`saved_fprs` (the stack
    /// pointer, frame pointer and link register are filtered out) with
    /// `locals_size` bytes of locals.
    fn frame(saved_gprs: GprSet, saved_fprs: FprSet, locals_size: u32) -> MachineFrame;
    /// Sets up `frame`: links a frame pointer, saves registers, reserves locals.
    fn emit_prologue(&mut self, frame: &MachineFrame);
    /// Tears down `frame` and restores saved registers. Does not return.
    fn emit_epilogue(&mut self, frame: &MachineFrame);
    /// Moves the stack pointer down by `bytes`, for code that writes to the new stack from its lowest address up. It
    /// touches the pages on the way (see `crate::asm::stack_probes`).
    fn allocate_stack(&mut self, bytes: i64);
}
