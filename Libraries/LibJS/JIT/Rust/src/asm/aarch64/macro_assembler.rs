/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The portable macro assembler on AArch64 (AAPCS64).

use super::super::Address;
use super::super::Architecture;
use super::super::AsmError;
use super::super::AtomicOperation;
use super::super::Condition;
use super::super::DoubleCondition;
use super::super::Fpr;
use super::super::FprSet;
use super::super::Gpr;
use super::super::GprSet;
use super::super::Index;
use super::super::IndexWidth;
use super::super::JumpPatch;
use super::super::Label;
use super::super::MachineFrame;
use super::super::NewCell;
use super::super::PortableMacroAssembler;
use super::super::Scale;
use super::super::StoreAddress;
use super::super::Width;
use super::super::Width::W32;
use super::super::Width::W64;
use super::super::constant_pool::ConstantPool;
use super::super::relocation::CellConstant;
use super::super::relocation::CompressedCell;
use super::super::relocation::EmbeddedCells;
use super::super::relocation::RelocationKind;
use super::super::stack_probes::needs_stack_probes;
use super::*;

/// Scratch register for address legalization and call targets.
const ADDRESS_SCRATCH: Gpr = X16;
/// Scratch register for immediates and intermediate values.
const VALUE_SCRATCH: Gpr = X17;
const FP_SCRATCH: Fpr = D31;

/// Whether the machine converts doubles to int32 values like JavaScript does (FEAT_JSCVT), which all Apple silicon does.
pub(super) const HAS_JSCVT: bool = cfg!(target_feature = "jsconv");

/// The macro assembler for AArch64. Wraps an `Assembler`, which stays
/// available for architecture specific code.
///
/// In this layer, register 31 always means SP.
#[derive(Debug)]
pub struct MacroAssembler<'a> {
    pub assembler: Assembler<'a>,
    pool: ConstantPool<'a>,
}

/// The encodings of the registers of a set (at most 32), in its order, as the first ones of an array and their count.
fn encodings(registers: impl Iterator<Item = u8>) -> ([u8; 32], usize) {
    let mut encodings = [0; 32];
    let mut count = 0;
    for register in registers {
        encodings[count] = register;
        count += 1;
    }
    (encodings, count)
}

/// The size of an atomic access of `size` bytes (1, 2 or 4).
fn atomic_size(size: u32) -> AtomicSize {
    match size {
        1 => AtomicSize::Byte,
        2 => AtomicSize::Half,
        _ => AtomicSize::Word,
    }
}

fn condition_code(condition: Condition) -> Cond {
    match condition {
        Condition::Equal | Condition::Zero => Cond::Eq,
        Condition::NotEqual | Condition::NonZero => Cond::Ne,
        Condition::LessThan => Cond::Lt,
        Condition::LessThanOrEqual => Cond::Le,
        Condition::GreaterThan => Cond::Gt,
        Condition::GreaterThanOrEqual => Cond::Ge,
        Condition::Below => Cond::Lo,
        Condition::BelowOrEqual => Cond::Ls,
        Condition::Above => Cond::Hi,
        Condition::AboveOrEqual => Cond::Hs,
        Condition::Negative => Cond::Mi,
        Condition::PositiveOrZero => Cond::Pl,
    }
}

/// The extension that makes 64 bits of the index of an address.
fn index_extend(width: IndexWidth) -> Extend {
    match width {
        IndexWidth::Low32 => Extend::Uxtw,
        IndexWidth::All64 => Extend::Uxtx,
    }
}

/// How a double condition maps onto the flags of `fcmp lhs, rhs`.
enum DoubleFlags {
    Single(Cond),
    /// Either condition code holds.
    Either(Cond, Cond),
}

fn double_flags(condition: DoubleCondition) -> DoubleFlags {
    use DoubleFlags::*;
    // fcmp sets NZCV to 0011 when unordered, 1000 for less, 0110 for equal
    // and 0010 for greater.
    match condition {
        DoubleCondition::Equal => Single(Cond::Eq),
        DoubleCondition::NotEqual => Either(Cond::Mi, Cond::Gt),
        DoubleCondition::LessThan => Single(Cond::Mi),
        DoubleCondition::LessThanOrEqual => Single(Cond::Ls),
        DoubleCondition::GreaterThan => Single(Cond::Gt),
        DoubleCondition::GreaterThanOrEqual => Single(Cond::Ge),
        DoubleCondition::EqualOrUnordered => Either(Cond::Eq, Cond::Vs),
        DoubleCondition::NotEqualOrUnordered => Single(Cond::Ne),
        DoubleCondition::LessThanOrUnordered => Single(Cond::Lt),
        DoubleCondition::LessThanOrEqualOrUnordered => Single(Cond::Le),
        DoubleCondition::GreaterThanOrUnordered => Single(Cond::Hi),
        DoubleCondition::GreaterThanOrEqualOrUnordered => Single(Cond::Pl),
        DoubleCondition::Ordered => Single(Cond::Vc),
        DoubleCondition::Unordered => Single(Cond::Vs),
    }
}

/// An add/sub immediate as `(imm12, shifted by 12)`, if encodable.
fn arithmetic_immediate(imm: u64) -> Option<(u32, bool)> {
    if imm < 4096 {
        Some((imm as u32, false))
    } else if imm & 0xfff == 0 && imm >> 12 < 4096 {
        Some(((imm >> 12) as u32, true))
    } else {
        None
    }
}

/// `imm` as the bits that one `eor` can flip and the rest, such that comparing a value to `imm` for equality takes fewer
/// instructions by flipping the former and comparing to the latter than by building `imm` in a register.
fn split_equality_immediate(width: Width, imm: i64) -> Option<(u64, i64)> {
    if arithmetic_immediate(imm.unsigned_abs()).is_some() {
        return None;
    }
    let imm = imm.cast_unsigned() & all_ones(width);
    let low = imm & 0xfff;
    let high = imm ^ low;
    // NB: Comparing to zero takes no instruction but the branch.
    let saves_instruction = low == 0 || Assembler::mov_imm_instruction_count(imm) > 1;
    (saves_instruction && encode_logical_immediate(high, width).is_some()).then_some((high, low.cast_signed()))
}

/// The mask with every bit of a value of `width`.
const fn all_ones(width: Width) -> u64 {
    match width {
        W32 => u32::MAX as u64,
        W64 => u64::MAX,
    }
}

/// The highest bit of a value of `width`.
const fn sign_bit(width: Width) -> u64 {
    match width {
        W32 => 1 << 31,
        W64 => 1 << 63,
    }
}

/// How an integer operation uses an immediate.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ArithmeticOp {
    Add,
    Sub,
}

impl ArithmeticOp {
    fn opposite(self) -> Self {
        match self {
            ArithmeticOp::Add => ArithmeticOp::Sub,
            ArithmeticOp::Sub => ArithmeticOp::Add,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LogicalOp {
    And,
    Or,
    Xor,
}

impl MacroAssembler<'_> {
    fn store_target(&mut self, address: &StoreAddress) -> Address {
        self.pool.store_target(address)
    }

    /// Completes code that tests assemble, like `PortableMacroAssembler::finish()`, without the cells it holds.
    #[cfg(test)]
    pub fn finish(self) -> Result<usize, AsmError> {
        PortableMacroAssembler::finish(self, &mut Vec::new())
    }

    /// Turns a portable address into an encodable operand for an access of
    /// `1 << size_log2` bytes, using `ADDRESS_SCRATCH` when needed.
    fn legalize(&mut self, address: &Address, size_log2: u32) -> MemOperand {
        let base = address.base;
        let displacement = address.displacement;
        let size = 1 << size_log2;
        let Some(Index {
            register: index,
            width,
            scale,
        }) = address.index
        else {
            let scaled = displacement >= 0 && displacement % size == 0 && displacement / size < 4096;
            if scaled || (-256..256).contains(&displacement) {
                return MemOperand::Offset(base, displacement);
            }
            self.assembler.mov_imm(W64, ADDRESS_SCRATCH, displacement as i64 as u64);
            return MemOperand::Register {
                base,
                index: ADDRESS_SCRATCH,
                extend: Extend::Uxtx,
                shifted: false,
            };
        };
        let extend = index_extend(width);
        let scale = u32::from(scale.log2());
        let index_fits = scale == 0 || scale == size_log2;
        if displacement == 0 && index_fits {
            return MemOperand::Register {
                base,
                index,
                extend,
                shifted: scale != 0,
            };
        }
        if displacement == 0 {
            // The extended form accepts SP as the base.
            self.assembler
                .add_extended(W64, ADDRESS_SCRATCH, base, index, extend, scale as u8);
            return MemOperand::Offset(ADDRESS_SCRATCH, 0);
        }
        self.assembler.mov_imm(W64, ADDRESS_SCRATCH, displacement as i64 as u64);
        self.assembler
            .add_extended(W64, ADDRESS_SCRATCH, base, ADDRESS_SCRATCH, Extend::Uxtx, 0);
        if index_fits {
            return MemOperand::Register {
                base: ADDRESS_SCRATCH,
                index,
                extend,
                shifted: scale != 0,
            };
        }
        self.assembler
            .add_extended(W64, ADDRESS_SCRATCH, ADDRESS_SCRATCH, index, extend, scale as u8);
        MemOperand::Offset(ADDRESS_SCRATCH, 0)
    }

    fn load_store(&mut self, op: MemOp, rt: u8, address: &Address) {
        let operand = self.legalize(address, op.size_log2());
        self.assembler.load_store_pairing(op, rt, operand);
    }

    /// Stores `imm` with the store `op` of 32 bits or fewer, from the zero register where it can.
    fn store_imm32_with(&mut self, op: MemOp, address: &Address, imm: u32) {
        let source = if imm == 0 {
            XZR
        } else {
            self.assembler.mov_imm(W32, VALUE_SCRATCH, u64::from(imm));
            VALUE_SCRATCH
        };
        self.load_store(op, source.0, address);
    }

    /// Moves the stack pointer, which is at an address that was touched, down by `size`, touching the pages on the way
    /// (see `crate::asm::stack_probes`).
    fn take_stack(&mut self, size: i32) {
        if needs_stack_probes(size) {
            self.arithmetic_imm(ArithmeticOp::Sub, W64, VALUE_SCRATCH, SP, i64::from(size));
            self.assembler.move_stack_pointer_down_to(VALUE_SCRATCH, Some(size));
        } else if size != 0 {
            self.arithmetic_imm(ArithmeticOp::Sub, W64, SP, SP, i64::from(size));
        }
    }

    /// `dst = lhs +/- imm`. Either register may be SP.
    fn arithmetic_imm(&mut self, op: ArithmeticOp, width: Width, dst: Gpr, lhs: Gpr, imm: i64) {
        let (op, magnitude) = if imm < 0 {
            (op.opposite(), imm.unsigned_abs())
        } else {
            (op, imm as u64)
        };
        let magnitude = match width {
            W32 => magnitude & 0xffff_ffff,
            W64 => magnitude,
        };
        if let Some((imm12, shift12)) = arithmetic_immediate(magnitude) {
            match op {
                ArithmeticOp::Add => self.assembler.add_imm(width, dst, lhs, imm12, shift12),
                ArithmeticOp::Sub => self.assembler.sub_imm(width, dst, lhs, imm12, shift12),
            }
            return;
        }
        self.mov_imm(width, VALUE_SCRATCH, magnitude);
        let uses_stack_pointer = dst == SP || lhs == SP;
        match (op, uses_stack_pointer) {
            // Only the extended register form accepts SP.
            (ArithmeticOp::Add, true) => {
                self.assembler
                    .add_extended(W64, dst, lhs, VALUE_SCRATCH, Extend::Uxtx, 0);
            }
            (ArithmeticOp::Sub, true) => {
                self.assembler
                    .sub_extended(W64, dst, lhs, VALUE_SCRATCH, Extend::Uxtx, 0);
            }
            (ArithmeticOp::Add, false) => self.assembler.add(width, dst, lhs, VALUE_SCRATCH, Shift::Lsl, 0),
            (ArithmeticOp::Sub, false) => self.assembler.sub(width, dst, lhs, VALUE_SCRATCH, Shift::Lsl, 0),
        }
    }

    /// The label of `value` in the constant pool.
    fn constant(&mut self, value: u64) -> Label {
        self.pool.constant(self.assembler.buffer_mut(), value)
    }

    /// The label of the 128-bit `value` in the constant pool.
    fn constant128(&mut self, value: u128) -> Label {
        self.pool.constant128(self.assembler.buffer_mut(), value)
    }

    /// The label of `cell` in the constant pool.
    fn cell_constant(&mut self, cell: CellConstant) -> Label {
        self.pool.cell_constant(self.assembler.buffer_mut(), cell)
    }

    /// `dst = compressed`, the compressed pointer of a cell, as a `movz` and a `movk` that `finish()` lists.
    fn mov_cell32(&mut self, dst: Gpr, compressed: u32) {
        let offset = self.assembler.mov_imm32_pair(dst, compressed);
        self.assembler
            .buffer_mut()
            .note_cell_place(offset, RelocationKind::Aarch64CompressedMove);
    }

    /// `dst = imm`, from the constant pool if building it would take more
    /// than two instructions.
    fn mov_imm(&mut self, width: Width, dst: Gpr, imm: u64) {
        if width == W64 {
            self.pool.check_plain_bits(imm);
        }
        self.mov_mask(width, dst, imm);
    }

    /// `dst = mask`, like `mov_imm()`, for a mask of bits to test, which is never a cell.
    fn mov_mask(&mut self, width: Width, dst: Gpr, imm: u64) {
        if width == W64 && Assembler::mov_imm_instruction_count(imm) > 2 {
            let label = self.constant(imm);
            self.assembler.ldr_literal(dst, label);
        } else {
            self.assembler.mov_imm(width, dst, imm);
        }
    }

    /// Adds `imm` to the value of `width` at `address`.
    fn add_to_memory_imm(&mut self, width: Width, address: &Address, imm: i32) {
        let (load, store) = match width {
            W32 => (MemOp::LdrW, MemOp::StrW),
            W64 => (MemOp::LdrX, MemOp::StrX),
        };
        // NB: Addressing may use ADDRESS_SCRATCH, which is free once the
        //     value is loaded.
        self.load_store(load, VALUE_SCRATCH.0, address);
        let magnitude = u64::from(imm.unsigned_abs());
        if arithmetic_immediate(magnitude).is_some() {
            self.arithmetic_imm(ArithmeticOp::Add, width, VALUE_SCRATCH, VALUE_SCRATCH, i64::from(imm));
        } else {
            self.mov_imm(width, ADDRESS_SCRATCH, i64::from(imm) as u64);
            self.assembler
                .add(width, VALUE_SCRATCH, VALUE_SCRATCH, ADDRESS_SCRATCH, Shift::Lsl, 0);
        }
        self.load_store(store, VALUE_SCRATCH.0, address);
    }

    /// A register move of `width`; 32-bit moves zero-extend even onto themselves.
    fn move_width(&mut self, width: Width, dst: Gpr, src: Gpr) {
        if dst != src || width == W32 {
            self.assembler.mov(width, dst, src);
        }
    }

    /// `dst = lhs +/- imm`, setting the flags.
    fn arithmetic_imm_set_flags(&mut self, op: ArithmeticOp, width: Width, dst: Gpr, lhs: Gpr, imm: i64) {
        // Negating i32::MIN or i64::MIN gives a magnitude that is never
        // encodable, so the flags of the opposite operation always match.
        if let Some((imm12, shift12)) = arithmetic_immediate(imm.unsigned_abs()) {
            let op = if imm < 0 { op.opposite() } else { op };
            match op {
                ArithmeticOp::Add => self.assembler.adds_imm(width, dst, lhs, imm12, shift12),
                ArithmeticOp::Sub => self.assembler.subs_imm(width, dst, lhs, imm12, shift12),
            }
            return;
        }
        self.mov_imm(width, VALUE_SCRATCH, imm as u64);
        match op {
            ArithmeticOp::Add => self.assembler.adds(width, dst, lhs, VALUE_SCRATCH, Shift::Lsl, 0),
            ArithmeticOp::Sub => self.assembler.subs(width, dst, lhs, VALUE_SCRATCH, Shift::Lsl, 0),
        }
    }

    fn logical_imm(&mut self, op: LogicalOp, width: Width, dst: Gpr, lhs: Gpr, imm: u64) {
        let imm = match width {
            W32 => imm & 0xffff_ffff,
            W64 => imm,
        };
        let all_ones = match width {
            W32 => u64::from(u32::MAX),
            W64 => u64::MAX,
        };
        // The bitmask encoding cannot express all zeros or all ones.
        if imm == 0 {
            match op {
                LogicalOp::And => self.assembler.movz(width, dst, 0, 0),
                LogicalOp::Or | LogicalOp::Xor => self.move_width(width, dst, lhs),
            }
            return;
        }
        if imm == all_ones {
            match op {
                LogicalOp::And => self.move_width(width, dst, lhs),
                LogicalOp::Or => self.assembler.movn(width, dst, 0, 0),
                LogicalOp::Xor => self.assembler.mvn(width, dst, lhs),
            }
            return;
        }
        if encode_logical_immediate(imm, width).is_some() {
            match op {
                LogicalOp::And => self.assembler.and_imm(width, dst, lhs, imm),
                LogicalOp::Or => self.assembler.orr_imm(width, dst, lhs, imm),
                LogicalOp::Xor => self.assembler.eor_imm(width, dst, lhs, imm),
            }
            return;
        }
        self.mov_imm(width, VALUE_SCRATCH, imm);
        match op {
            LogicalOp::And => self.assembler.and(width, dst, lhs, VALUE_SCRATCH, Shift::Lsl, 0),
            LogicalOp::Or => self.assembler.orr(width, dst, lhs, VALUE_SCRATCH, Shift::Lsl, 0),
            LogicalOp::Xor => self.assembler.eor(width, dst, lhs, VALUE_SCRATCH, Shift::Lsl, 0),
        }
    }

    fn compare_imm(&mut self, width: Width, lhs: Gpr, imm: i64) {
        self.arithmetic_imm_set_flags(ArithmeticOp::Sub, width, XZR, lhs, imm);
    }

    fn shift_imm(&mut self, op: Shift, width: Width, dst: Gpr, src: Gpr, amount: u8) {
        let amount = amount & (width.bits() as u8 - 1);
        if amount == 0 {
            return self.move_width(width, dst, src);
        }
        match op {
            Shift::Lsl => self.assembler.lsl_imm(width, dst, src, amount),
            Shift::Lsr => self.assembler.lsr_imm(width, dst, src, amount),
            Shift::Asr => self.assembler.asr_imm(width, dst, src, amount),
            Shift::Ror => unreachable!(),
        }
    }

    /// Branches on `value & mask` for a Zero/NonZero/Negative/PositiveOrZero
    /// condition.
    fn branch_test(&mut self, width: Width, condition: Condition, value: Gpr, mask: u64, target: Label) {
        let zero_test = matches!(condition, Condition::Zero | Condition::Equal);
        let non_zero_test = matches!(condition, Condition::NonZero | Condition::NotEqual);
        if mask == all_ones(width) && (zero_test || non_zero_test) {
            return self.branch_compare_imm(width, condition, value, 0, target);
        }
        if mask.is_power_of_two() && (zero_test || non_zero_test) {
            let bit = mask.trailing_zeros() as u8;
            if zero_test {
                self.assembler.tbz(value, bit, target);
            } else {
                self.assembler.tbnz(value, bit, target);
            }
            return;
        }
        // The sign of `value & mask` is the one of `value`, if the mask keeps it.
        if mask & sign_bit(width) != 0 {
            match condition {
                Condition::Negative => return self.branch_if_sign_is(width, value, true, target),
                Condition::PositiveOrZero => return self.branch_if_sign_is(width, value, false, target),
                _ => {}
            }
        }
        self.test_mask(width, value, mask);
        self.assembler.b_cond(condition_code(condition), target);
    }

    /// Branches if `value` is negative, or if it is not.
    fn branch_if_sign_is(&mut self, width: Width, value: Gpr, negative: bool, target: Label) {
        let bit = sign_bit(width).trailing_zeros() as u8;
        if negative {
            self.assembler.tbnz(value, bit, target);
        } else {
            self.assembler.tbz(value, bit, target);
        }
    }

    fn test_mask(&mut self, width: Width, value: Gpr, mask: u64) {
        if mask == all_ones(width) {
            self.assembler.tst(width, value, value);
        } else if encode_logical_immediate(mask, width).is_some() {
            self.assembler.tst_imm(width, value, mask);
        } else {
            self.mov_mask(width, VALUE_SCRATCH, mask);
            self.assembler.tst(width, value, VALUE_SCRATCH);
        }
    }

    fn branch_compare_imm(&mut self, width: Width, condition: Condition, lhs: Gpr, imm: i64, target: Label) {
        if imm == 0 {
            match condition {
                Condition::Equal | Condition::Zero => return self.assembler.cbz(width, lhs, target),
                Condition::NotEqual | Condition::NonZero => return self.assembler.cbnz(width, lhs, target),
                Condition::LessThan => return self.branch_if_sign_is(width, lhs, true, target),
                Condition::GreaterThanOrEqual => return self.branch_if_sign_is(width, lhs, false, target),
                _ => {}
            }
        }
        if matches!(condition, Condition::Equal | Condition::NotEqual)
            && let Some((high, low)) = split_equality_immediate(width, imm)
        {
            if width == W64 {
                self.pool.check_plain_bits(imm.cast_unsigned());
            }
            self.assembler.eor_imm(width, VALUE_SCRATCH, lhs, high);
            return self.branch_compare_imm(width, condition, VALUE_SCRATCH, low, target);
        }
        self.compare_imm(width, lhs, imm);
        self.assembler.b_cond(condition_code(condition), target);
    }

    /// Compares the bits of `value` from bit `shift` up with `imm` for equality or inequality.
    fn branch_high_bits(&mut self, condition: Condition, value: Gpr, imm: u32, shift: u8, target: Label) {
        // CMP can shift its right operand. Equality is symmetric, so put the constant on the left.
        assert!(matches!(condition, Condition::Equal | Condition::NotEqual));
        self.assembler.mov_imm(W32, VALUE_SCRATCH, u64::from(imm));
        self.assembler.subs(W64, XZR, VALUE_SCRATCH, value, Shift::Lsr, shift);
        self.assembler.b_cond(condition_code(condition), target);
    }

    fn set_double_condition(&mut self, condition: DoubleCondition, dst: Gpr) {
        match double_flags(condition) {
            DoubleFlags::Single(cond) => self.assembler.cset(W32, dst, cond),
            DoubleFlags::Either(first, second) => {
                // dst = first; then dst = second ? 1 : dst.
                self.assembler.cset(W32, dst, first);
                self.assembler.csinc(W32, dst, dst, XZR, second.invert());
            }
        }
    }

    /// Pushes registers in pairs with pre-indexed stores, in ascending order.
    fn push_registers(&mut self, registers: &[u8], is_fpr: bool) {
        for pair in registers.chunks(2) {
            match (pair, is_fpr) {
                ([a, b], false) => self.assembler.stp(Gpr(*a), Gpr(*b), PairOperand::PreIndex(SP, -16)),
                ([a, b], true) => self.assembler.stp_d(Fpr(*a), Fpr(*b), PairOperand::PreIndex(SP, -16)),
                ([a], false) => self.assembler.str(W64, Gpr(*a), MemOperand::PreIndex(SP, -16)),
                ([a], true) => self.assembler.str_d(Fpr(*a), MemOperand::PreIndex(SP, -16)),
                _ => unreachable!(),
            }
        }
    }

    /// Pops what `push_registers` pushed.
    fn pop_registers(&mut self, registers: &[u8], is_fpr: bool) {
        for pair in registers.chunks(2).rev() {
            match (pair, is_fpr) {
                ([a, b], false) => self.assembler.ldp(Gpr(*a), Gpr(*b), PairOperand::PostIndex(SP, 16)),
                ([a, b], true) => self.assembler.ldp_d(Fpr(*a), Fpr(*b), PairOperand::PostIndex(SP, 16)),
                ([a], false) => self.assembler.ldr(W64, Gpr(*a), MemOperand::PostIndex(SP, 16)),
                ([a], true) => self.assembler.ldr_d(Fpr(*a), MemOperand::PostIndex(SP, 16)),
                _ => unreachable!(),
            }
        }
    }
}

impl PortableMacroAssembler for MacroAssembler<'_> {
    type In<'a> = MacroAssembler<'a>;

    const ARCHITECTURE: Architecture = Architecture::AArch64;
    const ARGUMENT_GPRS: &'static [Gpr] = &[X0, X1, X2, X3, X4, X5, X6, X7];
    const ARGUMENT_FPRS: &'static [Fpr] = &[D0, D1, D2, D3, D4, D5, D6, D7];
    const RETURN_GPRS: [Gpr; 2] = [X0, X1];
    const CALLEE_SAVED_GPRS: GprSet = GprSet(0x7ff8_0000);
    const CALLEE_SAVED_FPRS: FprSet = FprSet(0x0000_ff00);
    /// x0-x17. x18 is the platform register and never touched.
    const CALLER_SAVED_GPRS: GprSet = GprSet(0x0003_ffff);
    const CALLER_SAVED_FPRS: FprSet = FprSet(0xffff_00ff);
    const SCRATCH_GPRS: GprSet = GprSet::of(&[ADDRESS_SCRATCH, VALUE_SCRATCH]);
    const SCRATCH_FPRS: FprSet = FprSet::of(&[FP_SCRATCH]);
    /// x0-x15 and x19-x28.
    const ALLOCATABLE_GPRS: GprSet = GprSet(0x1ff8_ffff);
    const ALLOCATABLE_FPRS: FprSet = FprSet(0x7fff_ffff);
    const STACK_POINTER: Gpr = SP;
    const FRAME_POINTER: Gpr = FP;

    fn new<'a>(code: &'a mut Column<u8>, work: &'a Zone) -> MacroAssembler<'a> {
        MacroAssembler {
            assembler: Assembler::new(code, work),
            pool: ConstantPool::new_in(work),
        }
    }

    fn offset(&self) -> usize {
        self.assembler.offset()
    }

    fn new_label(&mut self) -> Label {
        self.assembler.new_label()
    }

    fn bind(&mut self, label: Label) {
        self.pool.note_label();
        self.assembler.bind(label);
    }

    fn label_offset(&self, label: Label) -> Option<usize> {
        self.assembler.label_offset(label)
    }

    fn patchable_nop(&mut self) -> usize {
        let offset = self.assembler.offset();
        self.assembler.nop();
        offset
    }

    fn jump_patch(from: usize, to: usize) -> JumpPatch {
        // NB: `b` with a 26-bit word offset.
        let words = (to as i64 - from as i64) / 4;
        assert!((-(1 << 25)..(1 << 25)).contains(&words), "code is smaller than 128 MiB");
        JumpPatch::new(&(0x1400_0000 | (words as u32 & 0x03ff_ffff)).to_le_bytes())
    }

    fn bind_with_new_cell(&mut self, label: Label, cell: &mut NewCell) {
        let before = self.pool.position();
        self.bind(label);
        *cell = cell.moved_past_label(before, self.pool.position());
    }

    fn new_cell(&mut self, base: Gpr) -> NewCell {
        self.pool.new_cell(base)
    }

    fn finish(mut self, cells: &mut impl core::iter::Extend<(u32, RelocationKind)>) -> Result<usize, AsmError> {
        let data_offset = self.pool.finish(&mut self.assembler, cells)?;
        self.assembler.finish()?;
        Ok(data_offset)
    }

    fn forbid_untyped_cells(&mut self, cells: &EmbeddedCells<'_>) {
        self.pool.forbid_untyped_cells(cells);
    }

    fn unreachable(&mut self) {
        self.assembler.udf(0);
    }

    fn move64(&mut self, dst: Gpr, src: Gpr) {
        if dst == src {
            return;
        }
        if dst == SP || src == SP {
            self.assembler.mov_sp(dst, src);
        } else {
            self.assembler.mov(W64, dst, src);
        }
    }

    fn move32(&mut self, dst: Gpr, src: Gpr) {
        self.assembler.mov(W32, dst, src);
    }

    fn move_imm64(&mut self, dst: Gpr, imm: u64) {
        self.mov_imm(W64, dst, imm);
    }

    fn move_cell(&mut self, dst: Gpr, cell: CellConstant) {
        let label = self.cell_constant(cell);
        self.assembler.ldr_literal(dst, label);
    }

    fn move_imm32(&mut self, dst: Gpr, imm: u32) {
        self.assembler.mov_imm(W32, dst, u64::from(imm));
    }

    fn sign_extend32_to_64(&mut self, dst: Gpr, src: Gpr) {
        self.assembler.sxtw(dst, src);
    }

    fn load8(&mut self, dst: Gpr, address: &Address) {
        self.load_store(MemOp::Ldrb, dst.0, address);
    }

    fn load8_sign_extend(&mut self, dst: Gpr, address: &Address) {
        self.load_store(MemOp::LdrsbW, dst.0, address);
    }

    fn load16(&mut self, dst: Gpr, address: &Address) {
        self.load_store(MemOp::Ldrh, dst.0, address);
    }

    fn load16_sign_extend(&mut self, dst: Gpr, address: &Address) {
        self.load_store(MemOp::LdrshW, dst.0, address);
    }

    fn load32(&mut self, dst: Gpr, address: &Address) {
        self.load_store(MemOp::LdrW, dst.0, address);
    }

    fn load64(&mut self, dst: Gpr, address: &Address) {
        self.load_store(MemOp::LdrX, dst.0, address);
    }

    fn store8(&mut self, address: &StoreAddress, src: Gpr) {
        let address = &self.store_target(address);
        self.load_store(MemOp::Strb, src.0, address);
    }

    fn store16(&mut self, address: &StoreAddress, src: Gpr) {
        let address = &self.store_target(address);
        self.load_store(MemOp::Strh, src.0, address);
    }

    fn store32(&mut self, address: &StoreAddress, src: Gpr) {
        let address = &self.store_target(address);
        self.load_store(MemOp::StrW, src.0, address);
    }

    fn store64(&mut self, address: &StoreAddress, src: Gpr) {
        let address = &self.store_target(address);
        self.load_store(MemOp::StrX, src.0, address);
    }

    fn store_sum64(&mut self, address: &StoreAddress, lhs: Gpr, rhs: Gpr) {
        self.assembler.add(W64, VALUE_SCRATCH, lhs, rhs, Shift::Lsl, 0);
        self.store64(address, VALUE_SCRATCH);
    }

    fn store_imm8(&mut self, address: &StoreAddress, imm: u8) {
        let address = &self.store_target(address);
        self.store_imm32_with(MemOp::Strb, address, u32::from(imm));
    }

    fn store_imm8_in_table(&mut self, table: u64, index: Gpr, imm: u8) {
        self.mov_imm(W64, ADDRESS_SCRATCH, table);
        // NB: The address needs no scratch register, and the immediate goes in the other one.
        let address = Address::indexed(ADDRESS_SCRATCH, index, Scale::One, 0);
        self.store_imm32_with(MemOp::Strb, &address, u32::from(imm));
    }

    fn store_imm16(&mut self, address: &StoreAddress, imm: u16) {
        let address = &self.store_target(address);
        self.store_imm32_with(MemOp::Strh, address, u32::from(imm));
    }

    fn store_imm32(&mut self, address: &StoreAddress, imm: u32) {
        let address = &self.store_target(address);
        self.store_imm32_with(MemOp::StrW, address, imm);
    }

    fn store_cell32(&mut self, address: &StoreAddress, compressed: CompressedCell) {
        let address = &self.store_target(address);
        let compressed = compressed.bits();
        self.mov_cell32(VALUE_SCRATCH, compressed);
        self.load_store(MemOp::StrW, VALUE_SCRATCH.0, address);
    }

    fn store_cell64(&mut self, address: &StoreAddress, cell: CellConstant) {
        let address = &self.store_target(address);
        self.move_cell(VALUE_SCRATCH, cell);
        self.load_store(MemOp::StrX, VALUE_SCRATCH.0, address);
    }

    fn store_imm64(&mut self, address: &StoreAddress, imm: u64) {
        let address = &self.store_target(address);
        let source = if imm == 0 {
            XZR
        } else {
            self.mov_imm(W64, VALUE_SCRATCH, imm);
            VALUE_SCRATCH
        };
        self.load_store(MemOp::StrX, source.0, address);
    }

    fn add32_to_memory_imm(&mut self, address: &StoreAddress, imm: i32) {
        let address = &self.store_target(address);
        self.add_to_memory_imm(W32, address, imm);
    }

    fn add64_to_memory_imm(&mut self, address: &StoreAddress, imm: i32) {
        let address = &self.store_target(address);
        self.add_to_memory_imm(W64, address, imm);
    }

    fn address_with_index32(&mut self, base: Gpr, index: Gpr, temp: Gpr, scale: Scale, displacement: i32) -> Address {
        assert_ne!(temp, base, "x86-64 would overwrite the base with a copy of the index");
        Self::address_with_extended_index32(base, index, scale, displacement)
    }

    fn address_with_extended_index32(base: Gpr, index: Gpr, scale: Scale, displacement: i32) -> Address {
        Address {
            base,
            index: Some(Index {
                register: index,
                width: IndexWidth::Low32,
                scale,
            }),
            displacement,
        }
    }

    fn address_for_displacements(&mut self, address: &Address, temp: Gpr) -> Address {
        if address.index.is_none() {
            return *address;
        }
        let without_displacement = Address {
            displacement: 0,
            ..*address
        };
        self.load_effective_address(temp, &without_displacement);
        Address::new(temp, address.displacement)
    }

    fn load_effective_address(&mut self, dst: Gpr, address: &Address) {
        let mut base = address.base;
        if let Some(index) = address.index {
            let extend = index_extend(index.width);
            self.assembler
                .add_extended(W64, dst, address.base, index.register, extend, index.scale.log2());
            base = dst;
        }
        if address.displacement != 0 {
            self.arithmetic_imm(ArithmeticOp::Add, W64, dst, base, i64::from(address.displacement));
        } else {
            self.move64(dst, base);
        }
    }

    fn load_double(&mut self, dst: Fpr, address: &Address) {
        self.load_store(MemOp::LdrD, dst.0, address);
    }

    fn store_double(&mut self, address: &StoreAddress, src: Fpr) {
        let address = &self.store_target(address);
        self.load_store(MemOp::StrD, src.0, address);
    }

    fn load_imm128(&mut self, dst: Fpr, imm: u128) {
        self.pool.check_plain_bits(imm as u64);
        self.pool.check_plain_bits((imm >> 64) as u64);
        let label = self.constant128(imm);
        self.assembler.ldr_literal_quad(dst, label);
    }

    fn store128(&mut self, address: &StoreAddress, src: Fpr) {
        let address = &self.store_target(address);
        self.load_store(MemOp::StrQ, src.0, address);
    }

    fn load_float_as_double(&mut self, dst: Fpr, address: &Address) {
        self.load_store(MemOp::LdrS, dst.0, address);
        self.assembler.float_convert(FloatSize::Single, dst, dst);
    }

    fn store_double_as_float(&mut self, address: &StoreAddress, src: Fpr) {
        let address = &self.store_target(address);
        self.assembler.float_convert(FloatSize::Double, FP_SCRATCH, src);
        self.load_store(MemOp::StrS, FP_SCRATCH.0, address);
    }

    fn add32(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.assembler.add(W32, dst, lhs, rhs, Shift::Lsl, 0);
    }

    fn add32_imm(&mut self, dst: Gpr, lhs: Gpr, imm: i32) {
        self.arithmetic_imm(ArithmeticOp::Add, W32, dst, lhs, i64::from(imm));
    }

    fn add64(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.assembler.add(W64, dst, lhs, rhs, Shift::Lsl, 0);
    }

    fn add64_imm(&mut self, dst: Gpr, lhs: Gpr, imm: i64) {
        self.arithmetic_imm(ArithmeticOp::Add, W64, dst, lhs, imm);
    }

    fn sub32(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.assembler.sub(W32, dst, lhs, rhs, Shift::Lsl, 0);
    }

    fn sub32_imm(&mut self, dst: Gpr, lhs: Gpr, imm: i32) {
        self.arithmetic_imm(ArithmeticOp::Sub, W32, dst, lhs, i64::from(imm));
    }

    fn sub64(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.assembler.sub(W64, dst, lhs, rhs, Shift::Lsl, 0);
    }

    fn sub64_imm(&mut self, dst: Gpr, lhs: Gpr, imm: i64) {
        self.arithmetic_imm(ArithmeticOp::Sub, W64, dst, lhs, imm);
    }

    fn and32(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.assembler.and(W32, dst, lhs, rhs, Shift::Lsl, 0);
    }

    fn and32_imm(&mut self, dst: Gpr, lhs: Gpr, imm: u32) {
        self.logical_imm(LogicalOp::And, W32, dst, lhs, u64::from(imm));
    }

    fn and64_imm(&mut self, dst: Gpr, lhs: Gpr, imm: u64) {
        self.logical_imm(LogicalOp::And, W64, dst, lhs, imm);
    }

    fn or32(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.assembler.orr(W32, dst, lhs, rhs, Shift::Lsl, 0);
    }

    fn or32_imm(&mut self, dst: Gpr, lhs: Gpr, imm: u32) {
        self.logical_imm(LogicalOp::Or, W32, dst, lhs, u64::from(imm));
    }

    fn or64(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.assembler.orr(W64, dst, lhs, rhs, Shift::Lsl, 0);
    }

    fn or64_imm(&mut self, dst: Gpr, lhs: Gpr, imm: u64) {
        self.logical_imm(LogicalOp::Or, W64, dst, lhs, imm);
    }

    fn xor32(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.assembler.eor(W32, dst, lhs, rhs, Shift::Lsl, 0);
    }

    fn xor32_imm(&mut self, dst: Gpr, lhs: Gpr, imm: u32) {
        self.logical_imm(LogicalOp::Xor, W32, dst, lhs, u64::from(imm));
    }

    fn xor64(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.assembler.eor(W64, dst, lhs, rhs, Shift::Lsl, 0);
    }

    fn xor64_imm(&mut self, dst: Gpr, lhs: Gpr, imm: u64) {
        self.logical_imm(LogicalOp::Xor, W64, dst, lhs, imm);
    }

    fn xor64_imm_of_u48(&mut self, dst: Gpr, src: Gpr, imm: u64) {
        let (low, high) = (imm & 0xffff_ffff_ffff, (imm >> 48) as u16);
        if low == 0 || encode_logical_immediate(low, W64).is_some() {
            self.logical_imm(LogicalOp::Xor, W64, dst, src, low);
            // Zero bits become the bits of the constant.
            self.assembler.movk(W64, dst, high, 48);
        } else {
            self.xor64_imm(dst, src, imm);
        }
    }

    fn mul32(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.assembler.mul(W32, dst, lhs, rhs);
    }

    fn mul32_imm(&mut self, dst: Gpr, lhs: Gpr, imm: u32) {
        self.mov_imm(W32, VALUE_SCRATCH, u64::from(imm));
        self.assembler.mul(W32, dst, lhs, VALUE_SCRATCH);
    }

    fn mul64(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.assembler.mul(W64, dst, lhs, rhs);
    }

    fn neg32(&mut self, dst: Gpr, src: Gpr) {
        self.assembler.neg(W32, dst, src);
    }

    fn count_leading_zeros32(&mut self, dst: Gpr, src: Gpr) {
        self.assembler.clz(W32, dst, src);
    }

    fn zero_extend32_with_high16(&mut self, dst: Gpr, src: Gpr, high: u16) {
        self.assembler.mov(W32, dst, src);
        self.assembler.movk(W64, dst, high, 48);
    }

    fn set_high16(&mut self, dst: Gpr, src: Gpr, high: u16) {
        self.move64(dst, src);
        self.assembler.movk(W64, dst, high, 48);
    }

    fn byte_swap32(&mut self, dst: Gpr, src: Gpr) {
        self.assembler.rev(W32, dst, src);
    }

    fn byte_swap64(&mut self, dst: Gpr, src: Gpr) {
        self.assembler.rev(W64, dst, src);
    }

    fn shl32(&mut self, dst: Gpr, src: Gpr, amount: Gpr) {
        self.assembler.lsl(W32, dst, src, amount);
    }

    fn shl32_imm(&mut self, dst: Gpr, src: Gpr, amount: u8) {
        self.shift_imm(Shift::Lsl, W32, dst, src, amount);
    }

    fn shl64(&mut self, dst: Gpr, src: Gpr, amount: Gpr) {
        self.assembler.lsl(W64, dst, src, amount);
    }

    fn shl64_imm(&mut self, dst: Gpr, src: Gpr, amount: u8) {
        self.shift_imm(Shift::Lsl, W64, dst, src, amount);
    }

    fn shr32(&mut self, dst: Gpr, src: Gpr, amount: Gpr) {
        self.assembler.lsr(W32, dst, src, amount);
    }

    fn shr32_imm(&mut self, dst: Gpr, src: Gpr, amount: u8) {
        self.shift_imm(Shift::Lsr, W32, dst, src, amount);
    }

    fn shr64_imm(&mut self, dst: Gpr, src: Gpr, amount: u8) {
        self.shift_imm(Shift::Lsr, W64, dst, src, amount);
    }

    fn sar32(&mut self, dst: Gpr, src: Gpr, amount: Gpr) {
        self.assembler.asr(W32, dst, src, amount);
    }

    fn sar32_imm(&mut self, dst: Gpr, src: Gpr, amount: u8) {
        self.shift_imm(Shift::Asr, W32, dst, src, amount);
    }

    fn sar64_imm(&mut self, dst: Gpr, src: Gpr, amount: u8) {
        self.shift_imm(Shift::Asr, W64, dst, src, amount);
    }

    fn branch_add32_overflow(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr, overflow: Label) {
        self.assembler.adds(W32, dst, lhs, rhs, Shift::Lsl, 0);
        self.assembler.b_cond(Cond::Vs, overflow);
    }

    fn branch_add32_imm_overflow(&mut self, dst: Gpr, lhs: Gpr, imm: i32, overflow: Label) {
        self.arithmetic_imm_set_flags(ArithmeticOp::Add, W32, dst, lhs, i64::from(imm));
        self.assembler.b_cond(Cond::Vs, overflow);
    }

    fn branch_sub32_overflow(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr, overflow: Label) {
        self.assembler.subs(W32, dst, lhs, rhs, Shift::Lsl, 0);
        self.assembler.b_cond(Cond::Vs, overflow);
    }

    fn branch_sub32_imm_overflow(&mut self, dst: Gpr, lhs: Gpr, imm: i32, overflow: Label) {
        self.arithmetic_imm_set_flags(ArithmeticOp::Sub, W32, dst, lhs, i64::from(imm));
        self.assembler.b_cond(Cond::Vs, overflow);
    }

    fn branch_mul32_imm_overflow(&mut self, dst: Gpr, lhs: Gpr, imm: i32, overflow: Label) {
        if imm > 1 && imm.cast_unsigned().is_power_of_two() {
            // The shift lost nothing if shifting back gives the operand again.
            let amount = imm.trailing_zeros() as u8;
            let shifted = if dst == lhs { VALUE_SCRATCH } else { dst };
            self.assembler.lsl_imm(W32, shifted, lhs, amount);
            self.assembler.subs(W32, XZR, lhs, shifted, Shift::Asr, amount);
            self.assembler.b_cond(Cond::Ne, overflow);
            if shifted != dst {
                self.assembler.mov(W32, dst, shifted);
            }
            return;
        }
        self.mov_imm(W32, ADDRESS_SCRATCH, u64::from(imm.cast_unsigned()));
        self.branch_mul32_overflow(dst, lhs, ADDRESS_SCRATCH, overflow);
    }

    fn branch_mul32_overflow(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr, overflow: Label) {
        self.assembler.smull(VALUE_SCRATCH, lhs, rhs);
        self.assembler.check_smull_overflow(VALUE_SCRATCH);
        self.assembler.b_cond(Cond::Ne, overflow);
        self.assembler.mov(W32, dst, VALUE_SCRATCH);
    }

    fn branch32(&mut self, condition: Condition, lhs: Gpr, rhs: Gpr, target: Label) {
        self.assembler.cmp(W32, lhs, rhs);
        self.assembler.b_cond(condition_code(condition), target);
    }

    fn branch32_unless_below_both(&mut self, value: Gpr, first: Gpr, second: Gpr, target: Label) {
        // NB: Where the value is not below the first number, the flags say the same of the second one.
        const CARRY: u32 = 0b0010;
        self.assembler.cmp(W32, value, first);
        self.assembler.ccmp(W32, value, second, CARRY, Cond::Lo);
        self.assembler.b_cond(Cond::Hs, target);
    }

    fn branch32_imm(&mut self, condition: Condition, lhs: Gpr, imm: i32, target: Label) {
        self.branch_compare_imm(W32, condition, lhs, i64::from(imm), target);
    }

    fn branch64(&mut self, condition: Condition, lhs: Gpr, rhs: Gpr, target: Label) {
        self.assembler.cmp(W64, lhs, rhs);
        self.assembler.b_cond(condition_code(condition), target);
    }

    fn branch_if_stack_pointer_below(&mut self, limit: &Address, target: Label) {
        // NB: Only the extended register form reads register 31 as the stack pointer and not as the zero register.
        self.load_store(MemOp::LdrX, VALUE_SCRATCH.0, limit);
        self.assembler
            .subs_extended(W64, XZR, SP, VALUE_SCRATCH, Extend::Uxtx, 0);
        self.assembler.b_cond(Cond::Lo, target);
    }

    fn branch64_imm(&mut self, condition: Condition, lhs: Gpr, imm: i64, target: Label) {
        self.branch_compare_imm(W64, condition, lhs, imm, target);
    }

    fn branch_high16(&mut self, condition: Condition, value: Gpr, imm: u16, _temp: Gpr, target: Label) {
        self.branch_high_bits(condition, value, u32::from(imm), 48, target);
    }

    fn branch_high32(&mut self, condition: Condition, value: Gpr, imm: u32, _temp: Gpr, target: Label) {
        self.branch_high_bits(condition, value, imm, 32, target);
    }

    fn branch64_cell(&mut self, condition: Condition, lhs: Gpr, cell: CellConstant, target: Label) {
        self.move_cell(VALUE_SCRATCH, cell);
        self.branch64(condition, lhs, VALUE_SCRATCH, target);
    }

    fn branch32_memory_imm(&mut self, condition: Condition, address: &Address, imm: i32, target: Label) {
        self.load_store(MemOp::LdrW, ADDRESS_SCRATCH.0, address);
        self.branch_compare_imm(W32, condition, ADDRESS_SCRATCH, i64::from(imm), target);
    }

    fn branch32_memory_cell(
        &mut self,
        condition: Condition,
        address: &Address,
        compressed: CompressedCell,
        target: Label,
    ) {
        let compressed = compressed.bits();
        self.load_store(MemOp::LdrW, ADDRESS_SCRATCH.0, address);
        self.mov_cell32(VALUE_SCRATCH, compressed);
        self.assembler.cmp(W32, ADDRESS_SCRATCH, VALUE_SCRATCH);
        self.assembler.b_cond(condition_code(condition), target);
    }

    fn branch32_cell(&mut self, condition: Condition, lhs: Gpr, compressed: CompressedCell, target: Label) {
        let compressed = compressed.bits();
        self.mov_cell32(VALUE_SCRATCH, compressed);
        self.assembler.cmp(W32, lhs, VALUE_SCRATCH);
        self.assembler.b_cond(condition_code(condition), target);
    }

    fn branch_test8_memory(&mut self, condition: Condition, address: &Address, mask: u8, target: Label) {
        debug_assert!(matches!(condition, Condition::Zero | Condition::NonZero));
        self.load8(ADDRESS_SCRATCH, address);
        if mask == u8::MAX {
            self.branch32_imm(condition, ADDRESS_SCRATCH, 0, target);
        } else {
            self.branch_test32(condition, ADDRESS_SCRATCH, u32::from(mask), target);
        }
    }

    fn branch_test16_memory(&mut self, condition: Condition, address: &Address, mask: u16, target: Label) {
        debug_assert!(matches!(condition, Condition::Zero | Condition::NonZero));
        self.load16(ADDRESS_SCRATCH, address);
        self.branch_test32(condition, ADDRESS_SCRATCH, u32::from(mask), target);
    }

    fn branch8_memory_imm(&mut self, condition: Condition, address: &Address, imm: u8, target: Label) {
        self.load8(ADDRESS_SCRATCH, address);
        self.branch_compare_imm(W32, condition, ADDRESS_SCRATCH, i64::from(imm), target);
    }

    fn branch16_memory_imm(&mut self, condition: Condition, address: &Address, imm: u16, target: Label) {
        self.load_store(MemOp::Ldrh, ADDRESS_SCRATCH.0, address);
        self.branch_compare_imm(W32, condition, ADDRESS_SCRATCH, i64::from(imm), target);
    }

    fn branch32_memory(&mut self, condition: Condition, address: &Address, rhs: Gpr, target: Label) {
        self.load_store(MemOp::LdrW, ADDRESS_SCRATCH.0, address);
        self.assembler.cmp(W32, ADDRESS_SCRATCH, rhs);
        self.assembler.b_cond(condition_code(condition), target);
    }

    fn branch64_memory(&mut self, condition: Condition, address: &Address, rhs: Gpr, target: Label) {
        self.load_store(MemOp::LdrX, ADDRESS_SCRATCH.0, address);
        self.assembler.cmp(W64, ADDRESS_SCRATCH, rhs);
        self.assembler.b_cond(condition_code(condition), target);
    }

    fn branch64_memory_imm(&mut self, condition: Condition, address: &Address, imm: i64, target: Label) {
        self.load_store(MemOp::LdrX, ADDRESS_SCRATCH.0, address);
        self.branch_compare_imm(W64, condition, ADDRESS_SCRATCH, imm, target);
    }

    fn branch_test32(&mut self, condition: Condition, value: Gpr, mask: u32, target: Label) {
        self.branch_test(W32, condition, value, u64::from(mask), target);
    }

    fn branch_test32_register(&mut self, condition: Condition, value: Gpr, mask: Gpr, target: Label) {
        self.assembler.tst(W32, value, mask);
        self.assembler.b_cond(condition_code(condition), target);
    }

    fn branch_test64(&mut self, condition: Condition, value: Gpr, mask: u64, target: Label) {
        self.branch_test(W64, condition, value, mask, target);
    }

    fn compare32_set(&mut self, condition: Condition, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.assembler.cmp(W32, lhs, rhs);
        self.assembler.cset(W32, dst, condition_code(condition));
    }

    fn compare32_imm_set(&mut self, condition: Condition, dst: Gpr, lhs: Gpr, imm: i32) {
        self.compare_imm(W32, lhs, i64::from(imm));
        self.assembler.cset(W32, dst, condition_code(condition));
    }

    fn compare64_set(&mut self, condition: Condition, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.assembler.cmp(W64, lhs, rhs);
        self.assembler.cset(W32, dst, condition_code(condition));
    }

    fn compare64_imm_set(&mut self, condition: Condition, dst: Gpr, lhs: Gpr, imm: i64) {
        self.compare_imm(W64, lhs, imm);
        self.assembler.cset(W32, dst, condition_code(condition));
    }

    fn select32(&mut self, condition: Condition, lhs: Gpr, rhs: Gpr, dst: Gpr, if_true: Gpr, if_false: Gpr) {
        self.assembler.cmp(W32, lhs, rhs);
        self.assembler
            .csel(W32, dst, if_true, if_false, condition_code(condition));
    }

    fn jump(&mut self, target: Label) {
        self.assembler.b_unless_next(target);
    }

    fn jump_through_table(&mut self, value: Gpr, first: i32, targets: &[Label], otherwise: Label) {
        let table = self.pool.jump_table(self.assembler.buffer_mut(), targets);
        self.add32_imm(VALUE_SCRATCH, value, first.wrapping_neg());
        self.assembler.mov_imm(W32, ADDRESS_SCRATCH, targets.len() as u64);
        self.assembler.cmp(W32, VALUE_SCRATCH, ADDRESS_SCRATCH);
        self.assembler.b_cond(Cond::Hs, otherwise);
        self.assembler.adr(ADDRESS_SCRATCH, table);
        self.assembler.ldr(
            W32,
            VALUE_SCRATCH,
            MemOperand::Register {
                base: ADDRESS_SCRATCH,
                index: VALUE_SCRATCH,
                extend: Extend::Uxtw,
                shifted: true,
            },
        );
        self.assembler
            .sub(W64, ADDRESS_SCRATCH, ADDRESS_SCRATCH, VALUE_SCRATCH, Shift::Lsl, 0);
        self.assembler.br(ADDRESS_SCRATCH);
    }

    fn jump_passing_index(&mut self, index: u32, target: Label) {
        self.move_imm32(VALUE_SCRATCH, index);
        self.jump(target);
    }

    fn jumps_passing_indices(
        &mut self,
        labels: &[Label],
        first_index: u32,
        target: Label,
        bound: &mut dyn FnMut(&mut Self, usize),
    ) {
        /// The longest table, so that the branches before it reach their veneers.
        const MAX_TABLE_LENGTH: usize = 256;
        /// The code after a table takes more instructions than shorter tables save.
        const MIN_TABLE_LENGTH: usize = 6;

        let mut position = 0;
        for table in labels.chunks(MAX_TABLE_LENGTH) {
            let first = first_index + position as u32;
            if table.len() < MIN_TABLE_LENGTH {
                for (index, label) in (first..).zip(table) {
                    self.bind(*label);
                    bound(self, position);
                    self.jump_passing_index(index, target);
                    position += 1;
                }
                continue;
            }
            // OPTIMIZATION: Each label gets one BL, whose return address tells which one it was. The frame has the link
            //               register of the caller.
            let (start, find_index) = (self.new_label(), self.new_label());
            self.assembler.reserve(4 * table.len());
            self.bind(start);
            let start_offset = self.assembler.offset();
            for label in table {
                self.bind(*label);
                bound(self, position);
                self.assembler.bl(find_index);
                position += 1;
            }
            assert_eq!(
                self.assembler.offset() - start_offset,
                4 * table.len(),
                "something is between the jumps"
            );
            self.bind(find_index);
            self.assembler.adr(ADDRESS_SCRATCH, start);
            self.assembler
                .sub(W64, VALUE_SCRATCH, LR, ADDRESS_SCRATCH, Shift::Lsl, 0);
            // NB: The return address is after the BL.
            self.assembler.sub_imm(W64, VALUE_SCRATCH, VALUE_SCRATCH, 4, false);
            self.move_imm32(ADDRESS_SCRATCH, first);
            self.assembler
                .add(W32, VALUE_SCRATCH, ADDRESS_SCRATCH, VALUE_SCRATCH, Shift::Lsr, 2);
            self.jump(target);
        }
    }

    fn store_passed_index(&mut self, address: &StoreAddress) {
        // NB: Addressing only uses ADDRESS_SCRATCH.
        self.store32(address, VALUE_SCRATCH);
    }

    fn call(&mut self, target: Label) {
        self.pool.note_call();
        self.assembler.bl(target);
    }

    fn call_register(&mut self, target: Gpr) {
        self.pool.note_call();
        self.assembler.blr(target);
    }

    fn call_absolute(&mut self, address: u64) {
        self.pool.note_call();
        self.mov_imm(W64, ADDRESS_SCRATCH, address);
        self.assembler.blr(ADDRESS_SCRATCH);
    }

    fn jump_absolute(&mut self, address: u64) {
        self.mov_imm(W64, ADDRESS_SCRATCH, address);
        self.assembler.br(ADDRESS_SCRATCH);
    }

    fn ret(&mut self) {
        self.assembler.ret();
    }

    fn move_double(&mut self, dst: Fpr, src: Fpr) {
        if dst != src {
            self.assembler.float_unary(FloatUnary::Mov, FloatSize::Double, dst, src);
        }
    }

    fn move_double_imm(&mut self, dst: Fpr, value: f64) {
        let bits = value.to_bits();
        if encode_fp_immediate(value).is_some() {
            self.assembler.fmov_imm(dst, value);
        } else if bits == 0 {
            self.assembler.gpr_to_float(FloatSize::Double, dst, XZR);
        } else {
            let label = self.constant(bits);
            self.assembler.ldr_literal_double(dst, label);
        }
    }

    fn move_gpr_to_double(&mut self, dst: Fpr, src: Gpr) {
        self.assembler.gpr_to_float(FloatSize::Double, dst, src);
    }

    fn move_double_to_gpr(&mut self, dst: Gpr, src: Fpr) {
        self.assembler.float_to_gpr(FloatSize::Double, dst, src);
    }

    fn move_float_bits_to_double(&mut self, dst: Fpr, src: Gpr) {
        self.assembler.gpr_to_float(FloatSize::Single, dst, src);
        self.assembler.float_convert(FloatSize::Single, dst, dst);
    }

    fn move_double_as_float_bits(&mut self, dst: Gpr, src: Fpr) {
        self.assembler.float_convert(FloatSize::Double, FP_SCRATCH, src);
        self.assembler.float_to_gpr(FloatSize::Single, dst, FP_SCRATCH);
    }

    fn add_double(&mut self, dst: Fpr, lhs: Fpr, rhs: Fpr) {
        self.assembler
            .float_binary(FloatBinary::Add, FloatSize::Double, dst, lhs, rhs);
    }

    fn sub_double(&mut self, dst: Fpr, lhs: Fpr, rhs: Fpr) {
        self.assembler
            .float_binary(FloatBinary::Sub, FloatSize::Double, dst, lhs, rhs);
    }

    fn min_double(&mut self, dst: Fpr, lhs: Fpr, rhs: Fpr) {
        self.assembler
            .float_binary(FloatBinary::Min, FloatSize::Double, dst, lhs, rhs);
    }

    fn max_double(&mut self, dst: Fpr, lhs: Fpr, rhs: Fpr) {
        self.assembler
            .float_binary(FloatBinary::Max, FloatSize::Double, dst, lhs, rhs);
    }

    fn mul_double(&mut self, dst: Fpr, lhs: Fpr, rhs: Fpr) {
        self.assembler
            .float_binary(FloatBinary::Mul, FloatSize::Double, dst, lhs, rhs);
    }

    fn div_double(&mut self, dst: Fpr, lhs: Fpr, rhs: Fpr) {
        self.assembler
            .float_binary(FloatBinary::Div, FloatSize::Double, dst, lhs, rhs);
    }

    fn sqrt_double(&mut self, dst: Fpr, src: Fpr) {
        self.assembler
            .float_unary(FloatUnary::Sqrt, FloatSize::Double, dst, src);
    }

    fn floor_double(&mut self, dst: Fpr, src: Fpr) {
        self.assembler
            .float_unary(FloatUnary::RoundDown, FloatSize::Double, dst, src);
    }

    fn ceil_double(&mut self, dst: Fpr, src: Fpr) {
        self.assembler
            .float_unary(FloatUnary::RoundUp, FloatSize::Double, dst, src);
    }

    fn trunc_double(&mut self, dst: Fpr, src: Fpr) {
        self.assembler
            .float_unary(FloatUnary::RoundTowardZero, FloatSize::Double, dst, src);
    }

    fn round_double_to_float(&mut self, dst: Fpr, src: Fpr) {
        self.assembler.float_convert(FloatSize::Double, dst, src);
        self.assembler.float_convert(FloatSize::Single, dst, dst);
    }

    fn round_double_to_half(&mut self, dst: Fpr, src: Fpr) {
        self.assembler.fcvt_half_from_double(dst, src);
        self.assembler.fcvt_double_from_half(dst, dst);
    }

    fn neg_double(&mut self, dst: Fpr, src: Fpr) {
        self.assembler.float_unary(FloatUnary::Neg, FloatSize::Double, dst, src);
    }

    fn abs_double(&mut self, dst: Fpr, src: Fpr) {
        self.assembler.float_unary(FloatUnary::Abs, FloatSize::Double, dst, src);
    }

    fn convert_int32_to_double(&mut self, dst: Fpr, src: Gpr) {
        self.assembler.convert_to_float(true, W32, FloatSize::Double, dst, src);
    }

    fn convert_int64_to_double(&mut self, dst: Fpr, src: Gpr) {
        self.assembler.convert_to_float(true, W64, FloatSize::Double, dst, src);
    }

    fn branch_convert_double_to_int32_or_nan(&mut self, dst: Gpr, src: Fpr, fail: Label, nan: Label) {
        if HAS_JSCVT {
            // NB: This sets Z if the conversion was exact, which it is not for NaN and -0.
            self.assembler.fjcvtzs(dst, src);
            if nan == fail {
                self.assembler.b_cond(Cond::Ne, fail);
                return;
            }
            let done = self.assembler.new_label();
            self.assembler.b_cond(Cond::Eq, done);
            self.assembler.float_compare(FloatSize::Double, src, src);
            self.assembler.b_cond(Cond::Vc, fail);
            self.assembler.b(nan);
            self.assembler.bind(done);
            return;
        }
        // fcvtzs saturates and turns NaN into 0, so converting back and
        // comparing catches every inexact case ("ne" includes unordered).
        self.assembler
            .convert_to_integer(true, W32, FloatSize::Double, dst, src);
        self.assembler
            .convert_to_float(true, W32, FloatSize::Double, FP_SCRATCH, dst);
        self.assembler.float_compare(FloatSize::Double, FP_SCRATCH, src);
        if nan != fail {
            self.assembler.b_cond(Cond::Vs, nan);
        }
        self.assembler.b_cond(Cond::Ne, fail);
        let done = self.assembler.new_label();
        self.assembler.cbnz(W32, dst, done);
        self.assembler.float_to_gpr(FloatSize::Double, VALUE_SCRATCH, src);
        self.assembler.tbnz(VALUE_SCRATCH, 63, fail);
        self.assembler.bind(done);
    }

    fn truncate_double_to_int64(&mut self, dst: Gpr, src: Fpr) {
        self.assembler
            .convert_to_integer(true, W64, FloatSize::Double, dst, src);
    }

    fn branch_double_to_int32_modular(&mut self, dst: Gpr, src: Fpr, large: Label) -> bool {
        if HAS_JSCVT {
            self.assembler.fjcvtzs(dst, src);
            return false;
        }
        // NB: The conversion saturates, and subtracting 1 from the smallest int64 or -1 from the largest one overflows.
        //     NaN gives 0, like ToInt32.
        self.assembler
            .convert_to_integer(true, W64, FloatSize::Double, dst, src);
        const V: u32 = 1;
        self.assembler.cmp_imm(W64, dst, 1, false);
        self.assembler.ccmn_imm(W64, dst, 1, V, Cond::Vc);
        self.assembler.b_cond(Cond::Vs, large);
        self.assembler.mov(W32, dst, dst);
        true
    }

    fn branch_double(&mut self, condition: DoubleCondition, lhs: Fpr, rhs: Fpr, target: Label) {
        self.assembler.float_compare(FloatSize::Double, lhs, rhs);
        match double_flags(condition) {
            DoubleFlags::Single(cond) => self.assembler.b_cond(cond, target),
            DoubleFlags::Either(first, second) => {
                self.assembler.b_cond(first, target);
                self.assembler.b_cond(second, target);
            }
        }
    }

    fn compare_double_set(&mut self, condition: DoubleCondition, dst: Gpr, lhs: Fpr, rhs: Fpr) {
        self.assembler.float_compare(FloatSize::Double, lhs, rhs);
        self.set_double_condition(condition, dst);
    }

    fn frame(saved_gprs: GprSet, saved_fprs: FprSet, locals_size: u32) -> MachineFrame {
        let saved_gprs = saved_gprs.without(SP).without(FP).without(LR);
        let gpr_area = 16 * saved_gprs.len().div_ceil(2) as u32;
        let fpr_area = 16 * saved_fprs.len().div_ceil(2) as u32;
        let locals_size = locals_size.next_multiple_of(16);
        MachineFrame {
            saved_gprs,
            saved_fprs,
            locals_size,
            caller_stack_offset: locals_size + fpr_area + gpr_area + 16,
        }
    }

    fn emit_prologue(&mut self, frame: &MachineFrame) {
        self.assembler.stp(FP, LR, PairOperand::PreIndex(SP, -16));
        self.assembler.mov_sp(FP, SP);
        let (gprs, gpr_count) = encodings(frame.saved_gprs.iter().map(|register| register.0));
        let (fprs, fpr_count) = encodings(frame.saved_fprs.iter().map(|register| register.0));
        self.push_registers(&gprs[..gpr_count], false);
        self.push_registers(&fprs[..fpr_count], true);
        // NB: The pushes touched the stack down to where the locals start.
        self.take_stack(frame.locals_size as i32);
    }

    fn emit_epilogue(&mut self, frame: &MachineFrame) {
        if frame.locals_size != 0 {
            self.arithmetic_imm(ArithmeticOp::Add, W64, SP, SP, i64::from(frame.locals_size));
        }
        let (gprs, gpr_count) = encodings(frame.saved_gprs.iter().map(|register| register.0));
        let (fprs, fpr_count) = encodings(frame.saved_fprs.iter().map(|register| register.0));
        self.pop_registers(&fprs[..fpr_count], true);
        self.pop_registers(&gprs[..gpr_count], false);
        self.assembler.ldp(FP, LR, PairOperand::PostIndex(SP, 16));
    }

    fn atomic_load32(&mut self, size: u32, dst: Gpr, address: &Address) {
        self.load_effective_address(ADDRESS_SCRATCH, address);
        self.assembler.load_acquire(atomic_size(size), dst, ADDRESS_SCRATCH);
    }

    fn atomic_store32(&mut self, size: u32, address: &StoreAddress, src: Gpr) {
        let address = &self.store_target(address);
        self.load_effective_address(ADDRESS_SCRATCH, address);
        self.assembler.store_release(atomic_size(size), src, ADDRESS_SCRATCH);
    }

    // NB: The exclusive loops below take ARMv8.0 instructions, which every AArch64 processor has. The acquire load
    //     and release store make each sequentially consistent with the acquire loads and release stores above.

    fn atomic_rmw32(
        &mut self,
        op: AtomicOperation,
        size: u32,
        old: Gpr,
        address: &StoreAddress,
        operand: Gpr,
        temp: Gpr,
    ) {
        let address = &self.store_target(address);
        debug_assert!(old != operand && old != temp);
        let size = atomic_size(size);
        self.load_effective_address(ADDRESS_SCRATCH, address);
        // NB: No veneer pool may go between the exclusive load and store, which take three instructions at most with
        //     the operation between them.
        self.assembler.reserve_room(4 * 4);
        let retry = self.assembler.new_label();
        self.assembler.bind(retry);
        self.assembler.load_exclusive_acquire(size, old, ADDRESS_SCRATCH);
        let new = match op {
            AtomicOperation::Add => {
                self.assembler.add(W32, VALUE_SCRATCH, old, operand, Shift::Lsl, 0);
                VALUE_SCRATCH
            }
            AtomicOperation::Sub => {
                self.assembler.sub(W32, VALUE_SCRATCH, old, operand, Shift::Lsl, 0);
                VALUE_SCRATCH
            }
            AtomicOperation::And => {
                self.assembler.and(W32, VALUE_SCRATCH, old, operand, Shift::Lsl, 0);
                VALUE_SCRATCH
            }
            AtomicOperation::Or => {
                self.assembler.orr(W32, VALUE_SCRATCH, old, operand, Shift::Lsl, 0);
                VALUE_SCRATCH
            }
            AtomicOperation::Xor => {
                self.assembler.eor(W32, VALUE_SCRATCH, old, operand, Shift::Lsl, 0);
                VALUE_SCRATCH
            }
            AtomicOperation::Exchange => operand,
        };
        self.assembler.store_exclusive_release(size, temp, new, ADDRESS_SCRATCH);
        self.assembler.cbnz(W32, temp, retry);
    }

    fn atomic_compare_exchange32(
        &mut self,
        size: u32,
        old: Gpr,
        address: &StoreAddress,
        expected: Gpr,
        replacement: Gpr,
        temp: Gpr,
    ) {
        let address = &self.store_target(address);
        debug_assert!(old != expected && old != replacement && old != temp);
        let size = atomic_size(size);
        self.load_effective_address(ADDRESS_SCRATCH, address);
        // NB: No veneer pool may go between the exclusive load and store, which take four instructions with the
        //     comparison between them, and the forward branch grows a pool by one veneer.
        self.assembler.reserve_room(6 * 4);
        let (retry, done) = (self.assembler.new_label(), self.assembler.new_label());
        self.assembler.bind(retry);
        self.assembler.load_exclusive_acquire(size, old, ADDRESS_SCRATCH);
        // NB: Only the low bytes of `expected` are compared.
        match size {
            AtomicSize::Byte => self.assembler.subs_extended(W32, XZR, old, expected, Extend::Uxtb, 0),
            AtomicSize::Half => self.assembler.subs_extended(W32, XZR, old, expected, Extend::Uxth, 0),
            _ => self.assembler.cmp(W32, old, expected),
        }
        self.assembler.b_cond(Cond::Ne, done);
        self.assembler
            .store_exclusive_release(size, temp, replacement, ADDRESS_SCRATCH);
        self.assembler.cbnz(W32, temp, retry);
        self.assembler.bind(done);
    }

    fn spin_loop_hint(&mut self) {
        self.assembler.isb_sy();
    }

    fn allocate_stack(&mut self, bytes: i64) {
        // NB: The prologue may have moved the stack pointer without touching where it ended up.
        self.assembler.touch_stack_pointer();
        self.take_stack(i32::try_from(bytes).expect("stack allocations are smaller than 2 GiB"));
    }
}
