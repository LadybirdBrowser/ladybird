/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The portable macro assembler on x86-64 (System V ABI).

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

/// General scratch register: immediates, call targets, working values.
const SCRATCH: Gpr = R11;
/// Second scratch register, only used where `SCRATCH` is already taken.
const SCRATCH2: Gpr = R10;
const FP_SCRATCH: Fpr = XMM15;
/// The conversion instructions read an XMM register just to fill bits above the double,
/// which we never use. Take them from a register the allocator leaves to lowerings
/// (see LOWERING_FPRS) to avoid a dependency on the previous value of the destination.
const UNUSED_UPPER: Fpr = XMM2;

/// Which of two doubles `min_or_max_double()` takes.
#[derive(Clone, Copy)]
enum Extreme {
    Min,
    Max,
}

/// The macro assembler for x86-64. Wraps an `Assembler`, which stays
/// available for architecture specific code.
#[derive(Debug)]
pub struct MacroAssembler<'a> {
    pub assembler: Assembler<'a>,
    pool: ConstantPool<'a>,
}

fn condition_code(condition: Condition) -> Cond {
    match condition {
        Condition::Equal | Condition::Zero => Cond::Equal,
        Condition::NotEqual | Condition::NonZero => Cond::NotEqual,
        Condition::LessThan => Cond::Less,
        Condition::LessThanOrEqual => Cond::LessOrEqual,
        Condition::GreaterThan => Cond::Greater,
        Condition::GreaterThanOrEqual => Cond::GreaterOrEqual,
        Condition::Below => Cond::Below,
        Condition::BelowOrEqual => Cond::BelowOrEqual,
        Condition::Above => Cond::Above,
        Condition::AboveOrEqual => Cond::AboveOrEqual,
        Condition::Negative => Cond::Sign,
        Condition::PositiveOrZero => Cond::NotSign,
    }
}

/// How a double condition maps onto `ucomisd` flags.
enum DoubleFlags {
    /// One condition code, after `ucomisd lhs, rhs` or `ucomisd rhs, lhs`.
    Single { swap: bool, cond: Cond },
    /// Both condition codes must hold.
    Both(Cond, Cond),
    /// Either condition code holds.
    Either(Cond, Cond),
}

fn double_flags(condition: DoubleCondition) -> DoubleFlags {
    use DoubleFlags::*;
    // ucomisd sets ZF,PF,CF to 111 when unordered, 001 for less, 100 for
    // equal and 000 for greater. Ordered "less" conditions swap the operands
    // so they can use CF=0, which excludes unordered.
    match condition {
        DoubleCondition::Equal => Both(Cond::Equal, Cond::NotParity),
        DoubleCondition::NotEqual => Single {
            swap: false,
            cond: Cond::NotEqual,
        },
        DoubleCondition::LessThan => Single {
            swap: true,
            cond: Cond::Above,
        },
        DoubleCondition::LessThanOrEqual => Single {
            swap: true,
            cond: Cond::AboveOrEqual,
        },
        DoubleCondition::GreaterThan => Single {
            swap: false,
            cond: Cond::Above,
        },
        DoubleCondition::GreaterThanOrEqual => Single {
            swap: false,
            cond: Cond::AboveOrEqual,
        },
        DoubleCondition::EqualOrUnordered => Single {
            swap: false,
            cond: Cond::Equal,
        },
        DoubleCondition::NotEqualOrUnordered => Either(Cond::NotEqual, Cond::Parity),
        DoubleCondition::LessThanOrUnordered => Single {
            swap: false,
            cond: Cond::Below,
        },
        DoubleCondition::LessThanOrEqualOrUnordered => Single {
            swap: false,
            cond: Cond::BelowOrEqual,
        },
        DoubleCondition::GreaterThanOrUnordered => Single {
            swap: true,
            cond: Cond::Below,
        },
        DoubleCondition::GreaterThanOrEqualOrUnordered => Single {
            swap: true,
            cond: Cond::BelowOrEqual,
        },
        DoubleCondition::Ordered => Single {
            swap: false,
            cond: Cond::NotParity,
        },
        DoubleCondition::Unordered => Single {
            swap: false,
            cond: Cond::Parity,
        },
    }
}

impl<'a> BranchGroups<'a> for MacroAssembler<'a> {
    fn branch_assembler(&mut self) -> &mut Assembler<'a> {
        &mut self.assembler
    }
}

impl<'a> MacroAssembler<'a> {
    fn store_target(&mut self, address: &StoreAddress) -> Address {
        self.pool.store_target(address)
    }

    /// Completes code that tests assemble, like `PortableMacroAssembler::finish()`, without the cells it holds.
    #[cfg(test)]
    pub fn finish(self) -> Result<usize, AsmError> {
        PortableMacroAssembler::finish(self, &mut Vec::new())
    }

    /// The bytes the prologue of `frame` moves the stack pointer down by after saving the general purpose registers.
    fn reserved_frame_bytes(frame: &MachineFrame) -> u32 {
        frame.locals_size + 8 * frame.saved_fprs.len() as u32
    }

    fn convert_integer_to_double(&mut self, width: Width, dst: Fpr, src: Gpr) {
        if self.assembler.cpu_features().avx {
            self.assembler
                .vcvtsi2s(Precision::Double, width, dst, UNUSED_UPPER, src);
        } else {
            // Break the dependency on the old value of dst.
            self.assembler.xorpd(dst, dst);
            self.assembler.cvtsi2sd(width, dst, src);
        }
    }

    /// `dst = lhs op rhs` for a commutative operation.
    fn commutative(&mut self, op: AluOp, width: Width, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        if dst == lhs {
            self.assembler.alu_rr(op, width, dst, rhs);
        } else if dst == rhs {
            self.assembler.alu_rr(op, width, dst, lhs);
        } else {
            self.assembler.mov_rr(width, dst, lhs);
            self.assembler.alu_rr(op, width, dst, rhs);
        }
    }

    /// `dst = lhs + rhs`, leaving no particular flags.
    fn add(&mut self, width: Width, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        if dst == lhs || dst == rhs {
            self.commutative(AluOp::Add, width, dst, lhs, rhs);
            return;
        }
        // NB: RBP and R13 as the base take a displacement, with which LEA is slower on many processors, and
        //     RSP cannot be the index.
        let (base, index) = if matches!(lhs, RBP | R13) || rhs == RSP {
            (rhs, lhs)
        } else {
            (lhs, rhs)
        };
        self.assembler
            .lea(width, dst, &Address::indexed(base, index, Scale::One, 0));
    }

    /// `dst = lhs - rhs`, leaving the flags of the subtraction.
    fn subtract(&mut self, width: Width, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        if dst == lhs {
            self.assembler.sub_rr(width, dst, rhs);
        } else if dst == rhs {
            self.assembler.mov_rr(width, SCRATCH, lhs);
            self.assembler.sub_rr(width, SCRATCH, rhs);
            self.assembler.mov_rr(width, dst, SCRATCH);
        } else {
            self.assembler.mov_rr(width, dst, lhs);
            self.assembler.sub_rr(width, dst, rhs);
        }
    }

    /// `dst = lhs op imm`, with `imm` already in the instruction's range.
    fn with_imm32(&mut self, op: AluOp, width: Width, dst: Gpr, lhs: Gpr, imm: i32) {
        if dst != lhs {
            self.assembler.mov_rr(width, dst, lhs);
        }
        self.assembler.alu_ri(op, width, dst, imm);
    }

    /// `dst = lhs op imm` for a 64-bit operation with an arbitrary immediate.
    fn with_imm64(&mut self, op: AluOp, dst: Gpr, lhs: Gpr, imm: i64) {
        self.pool.check_plain_bits(imm as u64);
        if let Ok(imm) = i32::try_from(imm) {
            self.with_imm32(op, W64, dst, lhs, imm);
        } else {
            // NB: The immediate is an operand in the constant pool.
            self.mov_if_needed(W64, dst, lhs);
            let label = self.constant(imm as u64);
            self.assembler.alu_r_label(op, dst, label);
        }
    }

    /// Loads the `size` bytes (1, 2 or 4) at `address` into `dst`, zero-extended.
    fn load_zero_extended(&mut self, size: u32, dst: Gpr, address: &Address) {
        match size {
            1 => self.assembler.movzx8_rm(dst, address),
            2 => self.assembler.movzx16_rm(dst, address),
            _ => self.assembler.mov_rm(W32, dst, address),
        }
    }

    /// `dst` = the low `size` bytes (1, 2 or 4) of `src`, zero-extended.
    fn zero_extend(&mut self, size: u32, dst: Gpr, src: Gpr) {
        match size {
            1 => self.assembler.movzx8_rr(dst, src),
            2 => self.assembler.movzx16_rr(dst, src),
            _ => self.assembler.mov_rr(W32, dst, src),
        }
    }

    /// Runs `body` (with the register holding what rax held) for an instruction that compares with rax and leaves
    /// the old value of a location in it, then moves that value, zero-extended from the low `size` bytes, to `old`.
    /// Rax holds what it held before, unless it is `old`. The second scratch register keeps that meanwhile, and the
    /// first stays free for `body`.
    fn borrow_rax(&mut self, size: u32, old: Gpr, body: impl FnOnce(&mut Self, Gpr)) {
        self.assembler.mov_rr(W64, SCRATCH2, RAX);
        body(self, SCRATCH2);
        self.zero_extend(size, old, RAX);
        if old != RAX {
            self.assembler.mov_rr(W64, RAX, SCRATCH2);
        }
    }

    fn mov_if_needed(&mut self, width: Width, dst: Gpr, src: Gpr) {
        if dst != src {
            self.assembler.mov_rr(width, dst, src);
        }
    }

    fn shift_imm(&mut self, op: ShiftOp, width: Width, dst: Gpr, src: Gpr, amount: u8) {
        let amount = amount & (width.bits() as u8 - 1);
        if amount == 0 {
            // A 32-bit move still zero-extends, even onto itself.
            if dst != src || width == W32 {
                self.assembler.mov_rr(width, dst, src);
            }
            return;
        }
        self.mov_if_needed(width, dst, src);
        self.assembler.shift_ri(op, width, dst, amount);
    }

    /// Without BMI2 the count must be in CL. The allocator puts shift nodes' counts there
    /// (see `shift_amount_gpr()`), and other counts go through the scratch registers.
    fn shift_register(&mut self, op: ShiftX, width: Width, dst: Gpr, src: Gpr, amount: Gpr) {
        if self.assembler.cpu_features().bmi2 {
            self.assembler.shiftx(op, width, dst, src, amount);
            return;
        }
        let op = match op {
            ShiftX::Shl => ShiftOp::Shl,
            ShiftX::Shr => ShiftOp::Shr,
            ShiftX::Sar => ShiftOp::Sar,
        };
        if amount == RCX && dst != RCX {
            self.mov_if_needed(width, dst, src);
            self.assembler.shift_rcl(op, width, dst);
            return;
        }
        self.assembler.mov_rr(W64, SCRATCH, src);
        if amount != RCX {
            self.assembler.mov_rr(W64, SCRATCH2, RCX);
            self.assembler.mov_rr(W64, RCX, amount);
        }
        self.assembler.shift_rcl(op, width, SCRATCH);
        if amount != RCX {
            self.assembler.mov_rr(W64, RCX, SCRATCH2);
        }
        self.assembler.mov_rr(width, dst, SCRATCH);
    }

    /// The label of `cell` in the constant pool.
    fn cell_constant(&mut self, cell: CellConstant) -> Label {
        self.pool.cell_constant(self.assembler.buffer_mut(), cell)
    }

    /// Notes that the instruction just emitted ends in the 32-bit compressed pointer of a cell. Inside a branch group,
    /// which may emit its code again, the code buffer drops the place along with the code it rewinds.
    fn note_cell_immediate(&mut self) {
        let offset = self.assembler.offset() - 4;
        self.assembler
            .buffer_mut()
            .note_cell_place(offset, RelocationKind::X86CompressedImmediate);
    }

    /// The label of `value` in the constant pool.
    fn constant(&mut self, value: u64) -> Label {
        self.pool.constant(self.assembler.buffer_mut(), value)
    }

    /// The label of the 128-bit `value` in the constant pool.
    fn constant128(&mut self, value: u128) -> Label {
        self.pool.constant128(self.assembler.buffer_mut(), value)
    }

    fn compare_imm(&mut self, width: Width, lhs: Gpr, imm: i64) {
        if imm == 0 {
            self.assembler.test_rr(width, lhs, lhs);
        } else if let Ok(imm) = i32::try_from(imm) {
            if width == W64 {
                self.pool.check_plain_bits(imm as u64);
            }
            self.assembler.cmp_ri(width, lhs, imm);
        } else {
            self.pool.check_plain_bits(imm as u64);
            let label = self.constant(imm as u64);
            self.assembler.cmp_r_label(lhs, label);
        }
    }

    fn test_mask(&mut self, width: Width, value: Gpr, mask: u64) {
        let all_ones = match width {
            W32 => u64::from(u32::MAX),
            W64 => u64::MAX,
        };
        if mask == all_ones {
            self.assembler.test_rr(width, value, value);
        } else if width == W32 {
            self.assembler.test_ri(W32, value, mask as u32 as i32);
        } else if let Ok(imm) = i32::try_from(mask as i64) {
            self.assembler.test_ri(W64, value, imm);
        } else {
            self.assembler.mov_ri(SCRATCH, mask);
            self.assembler.test_rr(W64, value, SCRATCH);
        }
    }

    fn set_condition(&mut self, cond: Cond, dst: Gpr) {
        self.assembler.setcc(cond, dst);
        self.assembler.movzx8_rr(dst, dst);
    }

    fn compare_doubles(&mut self, swap: bool, lhs: Fpr, rhs: Fpr) {
        if swap {
            self.assembler.ucomisd(rhs, lhs);
        } else {
            self.assembler.ucomisd(lhs, rhs);
        }
    }

    /// `Math.min` or `Math.max` of two doubles: `minsd` or `maxsd` where
    /// they are ordered and differ, the bitwise or (for the minimum) or and
    /// (for the maximum) where they are equal, which makes -0 the minimum
    /// and +0 the maximum of zeros, and NaN where either is NaN.
    fn min_or_max_double(&mut self, extreme: Extreme, dst: Fpr, lhs: Fpr, rhs: Fpr) {
        let (unordered, differ, done) = (
            self.assembler.new_label(),
            self.assembler.new_label(),
            self.assembler.new_label(),
        );
        // UCOMISD sets ZF for unordered operands too. A single JNE takes
        // the common path where MINSD and MAXSD already have JS semantics.
        self.assembler.ucomisd(lhs, rhs);
        self.assembler.jcc(Cond::NotEqual, differ);
        self.assembler.jcc(Cond::Parity, unordered);
        // Keep the other operand intact if the destination aliases the right input.
        let (first, second) = if dst == rhs { (rhs, lhs) } else { (lhs, rhs) };
        self.move_double(dst, first);
        match extreme {
            Extreme::Min => self.assembler.orpd(dst, second),
            Extreme::Max => self.assembler.andpd(dst, second),
        }
        self.assembler.jmp(done);
        self.assembler.bind(unordered);
        self.assembler
            .vfloat_rrr(FloatOp::Add, Precision::Double, dst, first, second);
        self.assembler.jmp(done);
        self.assembler.bind(differ);
        let op = match extreme {
            Extreme::Min => FloatOp::Min,
            Extreme::Max => FloatOp::Max,
        };
        self.assembler.vfloat_rrr(op, Precision::Double, dst, first, second);
        self.assembler.bind(done);
    }

    /// `dst = lhs op rhs` for an SSE operation where `dst` must be the left operand.
    fn double_operation(
        &mut self,
        operation: fn(&mut Assembler<'a>, Fpr, Fpr),
        commutative: bool,
        dst: Fpr,
        lhs: Fpr,
        rhs: Fpr,
    ) {
        if dst == lhs {
            operation(&mut self.assembler, dst, rhs);
        } else if dst == rhs {
            if commutative {
                operation(&mut self.assembler, dst, lhs);
            } else {
                self.assembler.movapd_rr(FP_SCRATCH, lhs);
                operation(&mut self.assembler, FP_SCRATCH, rhs);
                self.assembler.movapd_rr(dst, FP_SCRATCH);
            }
        } else {
            self.assembler.movapd_rr(dst, lhs);
            operation(&mut self.assembler, dst, rhs);
        }
    }
}

impl PortableMacroAssembler for MacroAssembler<'_> {
    type In<'a> = MacroAssembler<'a>;

    const ARCHITECTURE: Architecture = Architecture::X86_64;
    const ARGUMENT_GPRS: &'static [Gpr] = &[RDI, RSI, RDX, RCX, R8, R9];
    const ARGUMENT_FPRS: &'static [Fpr] = &[XMM0, XMM1, XMM2, XMM3, XMM4, XMM5, XMM6, XMM7];
    const RETURN_GPRS: [Gpr; 2] = [RAX, RDX];
    const CALLEE_SAVED_GPRS: GprSet = GprSet::of(&[RBX, RBP, R12, R13, R14, R15]);
    const CALLEE_SAVED_FPRS: FprSet = FprSet::EMPTY;
    const CALLER_SAVED_GPRS: GprSet = GprSet::of(&[RAX, RCX, RDX, RSI, RDI, R8, R9, R10, R11]);
    const CALLER_SAVED_FPRS: FprSet = FprSet(0xffff);
    const SCRATCH_GPRS: GprSet = GprSet::of(&[SCRATCH, SCRATCH2]);
    const SCRATCH_FPRS: FprSet = FprSet::of(&[FP_SCRATCH]);
    const ALLOCATABLE_GPRS: GprSet = GprSet::of(&[RAX, RCX, RDX, RBX, RSI, RDI, R8, R9, R12, R13, R14, R15]);
    const ALLOCATABLE_FPRS: FprSet = FprSet(0x7fff);
    const STACK_POINTER: Gpr = RSP;
    const FRAME_POINTER: Gpr = RBP;

    fn shift_amount_gpr() -> Option<Gpr> {
        (!CpuFeatures::host().bmi2).then_some(RCX)
    }

    fn new<'a>(code: &'a mut Column<u8>, work: &'a Zone) -> MacroAssembler<'a> {
        MacroAssembler {
            assembler: Assembler::for_host(code, work),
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
        // NB: As long as `jmp rel32`.
        self.assembler.nops(5);
        offset
    }

    fn jump_patch(from: usize, to: usize) -> JumpPatch {
        let displacement = i32::try_from(to as i64 - (from as i64 + 5)).expect("code is smaller than 2 GiB");
        let [b0, b1, b2, b3] = displacement.to_le_bytes();
        JumpPatch::new(&[0xe9, b0, b1, b2, b3])
    }

    fn bind_with_new_cell(&mut self, label: Label, cell: &mut NewCell) {
        let before = self.pool.position();
        self.bind(label);
        *cell = cell.moved_past_label(before, self.pool.position());
    }

    fn new_cell(&mut self, base: Gpr) -> NewCell {
        self.pool.new_cell(base)
    }

    fn finish(mut self, cells: &mut impl Extend<(u32, RelocationKind)>) -> Result<usize, AsmError> {
        let data_offset = self.pool.finish(&mut self.assembler, cells)?;
        self.assembler.finish()?;
        Ok(data_offset)
    }

    fn forbid_untyped_cells(&mut self, cells: &EmbeddedCells<'_>) {
        self.pool.forbid_untyped_cells(cells);
    }

    fn unreachable(&mut self) {
        self.assembler.ud2();
    }

    fn move64(&mut self, dst: Gpr, src: Gpr) {
        self.mov_if_needed(W64, dst, src);
    }

    fn move32(&mut self, dst: Gpr, src: Gpr) {
        self.assembler.mov_rr(W32, dst, src);
    }

    fn move_imm64(&mut self, dst: Gpr, imm: u64) {
        self.pool.check_plain_bits(imm);
        self.assembler.mov_ri(dst, imm);
    }

    fn move_cell(&mut self, dst: Gpr, cell: CellConstant) {
        let label = self.cell_constant(cell);
        self.assembler.mov_r_label(dst, label);
    }

    fn move_imm32(&mut self, dst: Gpr, imm: u32) {
        self.assembler.mov_ri32(dst, imm);
    }

    fn sign_extend32_to_64(&mut self, dst: Gpr, src: Gpr) {
        self.assembler.movsxd_rr(dst, src);
    }

    fn load8(&mut self, dst: Gpr, address: &Address) {
        self.assembler.movzx8_rm(dst, address);
    }

    fn load8_sign_extend(&mut self, dst: Gpr, address: &Address) {
        self.assembler.movsx8_rm(W32, dst, address);
    }

    fn load16(&mut self, dst: Gpr, address: &Address) {
        self.assembler.movzx16_rm(dst, address);
    }

    fn load16_sign_extend(&mut self, dst: Gpr, address: &Address) {
        self.assembler.movsx16_rm(W32, dst, address);
    }

    fn load32(&mut self, dst: Gpr, address: &Address) {
        self.assembler.mov_rm(W32, dst, address);
    }

    fn load64(&mut self, dst: Gpr, address: &Address) {
        self.assembler.mov_rm(W64, dst, address);
    }

    fn store8(&mut self, address: &StoreAddress, src: Gpr) {
        let address = &self.store_target(address);
        self.assembler.mov8_mr(address, src);
    }

    fn store16(&mut self, address: &StoreAddress, src: Gpr) {
        let address = &self.store_target(address);
        self.assembler.mov16_mr(address, src);
    }

    fn store32(&mut self, address: &StoreAddress, src: Gpr) {
        let address = &self.store_target(address);
        self.assembler.mov_mr(W32, address, src);
    }

    fn store64(&mut self, address: &StoreAddress, src: Gpr) {
        let address = &self.store_target(address);
        self.assembler.mov_mr(W64, address, src);
    }

    fn store_sum64(&mut self, address: &StoreAddress, lhs: Gpr, rhs: Gpr) {
        self.assembler
            .lea(W64, SCRATCH, &Address::indexed(lhs, rhs, Scale::One, 0));
        self.store64(address, SCRATCH);
    }

    fn store_imm8(&mut self, address: &StoreAddress, imm: u8) {
        let address = &self.store_target(address);
        self.assembler.mov8_mi(address, imm);
    }

    // OPTIMIZATION: A 16-bit immediate after an operand-size prefix stalls the legacy decoders for a few cycles, which
    //               a store of the low half of a register avoids.
    fn store_imm8_in_table(&mut self, table: u64, index: Gpr, imm: u8) {
        self.move_imm64(SCRATCH, table);
        self.assembler
            .mov8_mi(&Address::indexed(SCRATCH, index, Scale::One, 0), imm);
    }

    fn store_imm16(&mut self, address: &StoreAddress, imm: u16) {
        let address = &self.store_target(address);
        self.assembler.mov_ri32(SCRATCH, u32::from(imm));
        self.assembler.mov16_mr(address, SCRATCH);
    }

    fn store_imm32(&mut self, address: &StoreAddress, imm: u32) {
        let address = &self.store_target(address);
        self.assembler.mov_mi(W32, address, imm as i32);
    }

    fn store_cell32(&mut self, address: &StoreAddress, compressed: CompressedCell) {
        let address = &self.store_target(address);
        let compressed = compressed.bits();
        self.assembler.mov_mi(W32, address, compressed as i32);
        self.note_cell_immediate();
    }

    fn store_imm64(&mut self, address: &StoreAddress, imm: u64) {
        let address = &self.store_target(address);
        if let Ok(imm) = i32::try_from(imm as i64) {
            self.pool.check_plain_bits(imm as u64);
            self.assembler.mov_mi(W64, address, imm);
        } else {
            self.move_imm64(SCRATCH, imm);
            self.assembler.mov_mr(W64, address, SCRATCH);
        }
    }

    fn store_cell64(&mut self, address: &StoreAddress, cell: CellConstant) {
        let address = &self.store_target(address);
        self.move_cell(SCRATCH, cell);
        self.assembler.mov_mr(W64, address, SCRATCH);
    }

    fn add32_to_memory_imm(&mut self, address: &StoreAddress, imm: i32) {
        let address = &self.store_target(address);
        self.assembler.alu_mi(AluOp::Add, W32, address, imm);
    }

    fn add64_to_memory_imm(&mut self, address: &StoreAddress, imm: i32) {
        let address = &self.store_target(address);
        self.assembler.alu_mi(AluOp::Add, W64, address, imm);
    }

    fn address_with_index32(&mut self, base: Gpr, index: Gpr, temp: Gpr, scale: Scale, displacement: i32) -> Address {
        assert_ne!(temp, base, "the copy of the index would overwrite the base");
        self.move32(temp, index);
        Address::indexed(base, temp, scale, displacement)
    }

    fn address_with_extended_index32(base: Gpr, index: Gpr, scale: Scale, displacement: i32) -> Address {
        Address::indexed(base, index, scale, displacement)
    }

    fn address_for_displacements(&mut self, address: &Address, _temp: Gpr) -> Address {
        *address
    }

    fn load_effective_address(&mut self, dst: Gpr, address: &Address) {
        self.assembler.lea(W64, dst, address);
    }

    fn load_double(&mut self, dst: Fpr, address: &Address) {
        self.assembler.movsd_rm(dst, address);
    }

    fn store_double(&mut self, address: &StoreAddress, src: Fpr) {
        let address = &self.store_target(address);
        self.assembler.movsd_mr(address, src);
    }

    fn load_imm128(&mut self, dst: Fpr, imm: u128) {
        self.pool.check_plain_bits(imm as u64);
        self.pool.check_plain_bits((imm >> 64) as u64);
        let label = self.constant128(imm);
        self.assembler.movups_r_label(dst, label);
    }

    fn store128(&mut self, address: &StoreAddress, src: Fpr) {
        let address = &self.store_target(address);
        self.assembler.movups_mr(address, src);
    }

    fn load_float_as_double(&mut self, dst: Fpr, address: &Address) {
        if self.assembler.cpu_features().avx {
            self.assembler.vcvtss2sd_rm(dst, UNUSED_UPPER, address);
        } else {
            self.assembler.movss_rm(dst, address);
            self.assembler.cvtss2sd(dst, dst);
        }
    }

    fn store_double_as_float(&mut self, address: &StoreAddress, src: Fpr) {
        let address = &self.store_target(address);
        self.assembler.cvtsd2ss(FP_SCRATCH, src);
        self.assembler.movss_mr(address, FP_SCRATCH);
    }

    fn add32(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.add(W32, dst, lhs, rhs);
    }

    fn add32_imm(&mut self, dst: Gpr, lhs: Gpr, imm: i32) {
        if dst == lhs {
            self.assembler.add_ri(W32, dst, imm);
        } else {
            self.assembler.lea(W32, dst, &Address::new(lhs, imm));
        }
    }

    fn add64(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.add(W64, dst, lhs, rhs);
    }

    fn add64_imm(&mut self, dst: Gpr, lhs: Gpr, imm: i64) {
        match i32::try_from(imm) {
            Ok(imm) if dst != lhs => self.assembler.lea(W64, dst, &Address::new(lhs, imm)),
            _ => self.with_imm64(AluOp::Add, dst, lhs, imm),
        }
    }

    fn sub32(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.subtract(W32, dst, lhs, rhs);
    }

    fn sub32_imm(&mut self, dst: Gpr, lhs: Gpr, imm: i32) {
        self.with_imm32(AluOp::Sub, W32, dst, lhs, imm);
    }

    fn sub64(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.subtract(W64, dst, lhs, rhs);
    }

    fn sub64_imm(&mut self, dst: Gpr, lhs: Gpr, imm: i64) {
        self.with_imm64(AluOp::Sub, dst, lhs, imm);
    }

    fn and32(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.commutative(AluOp::And, W32, dst, lhs, rhs);
    }

    fn and32_imm(&mut self, dst: Gpr, lhs: Gpr, imm: u32) {
        self.with_imm32(AluOp::And, W32, dst, lhs, imm as i32);
    }

    fn and64_imm(&mut self, dst: Gpr, lhs: Gpr, imm: u64) {
        if imm == u64::from(u32::MAX) {
            // Zero-extending move.
            self.assembler.mov_rr(W32, dst, lhs);
        } else {
            self.with_imm64(AluOp::And, dst, lhs, imm as i64);
        }
    }

    fn replace_high_bits64(&mut self, dst: Gpr, value: Gpr, low_mask: u64, high: u64) {
        assert_eq!(high & low_mask, 0);
        if self.assembler.cpu_features().bmi1 {
            // NB: The inverted low bits of the value, which the exclusive or inverts back while it adds the others.
            let flipped = high | low_mask;
            self.pool.check_plain_bits(low_mask);
            self.pool.check_plain_bits(flipped);
            let (low_mask, flipped) = (self.constant(low_mask), self.constant(flipped));
            self.assembler.andn_r_label(dst, value, low_mask);
            self.assembler.alu_r_label(AluOp::Xor, dst, flipped);
        } else {
            self.and64_imm(dst, value, low_mask);
            self.or64_imm(dst, dst, high);
        }
    }

    fn or32(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.commutative(AluOp::Or, W32, dst, lhs, rhs);
    }

    fn or32_imm(&mut self, dst: Gpr, lhs: Gpr, imm: u32) {
        self.with_imm32(AluOp::Or, W32, dst, lhs, imm as i32);
    }

    fn or64(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.commutative(AluOp::Or, W64, dst, lhs, rhs);
    }

    fn or64_imm(&mut self, dst: Gpr, lhs: Gpr, imm: u64) {
        self.with_imm64(AluOp::Or, dst, lhs, imm as i64);
    }

    fn xor32(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.commutative(AluOp::Xor, W32, dst, lhs, rhs);
    }

    fn xor32_imm(&mut self, dst: Gpr, lhs: Gpr, imm: u32) {
        self.with_imm32(AluOp::Xor, W32, dst, lhs, imm as i32);
    }

    fn xor64(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.commutative(AluOp::Xor, W64, dst, lhs, rhs);
    }

    fn xor64_imm(&mut self, dst: Gpr, lhs: Gpr, imm: u64) {
        self.with_imm64(AluOp::Xor, dst, lhs, imm as i64);
    }

    fn xor64_imm_of_u48(&mut self, dst: Gpr, src: Gpr, imm: u64) {
        if dst == src {
            self.xor64_imm(dst, src, imm);
        } else {
            self.move_imm64(dst, imm);
            self.xor64(dst, dst, src);
        }
    }

    fn mul32(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        if dst == rhs {
            self.assembler.imul_rr(W32, dst, lhs);
        } else {
            self.mov_if_needed(W32, dst, lhs);
            self.assembler.imul_rr(W32, dst, rhs);
        }
    }

    fn mul32_imm(&mut self, dst: Gpr, lhs: Gpr, imm: u32) {
        self.assembler.imul_rri(W32, dst, lhs, imm as i32);
    }

    fn mul64(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        if dst == rhs {
            self.assembler.imul_rr(W64, dst, lhs);
        } else {
            self.mov_if_needed(W64, dst, lhs);
            self.assembler.imul_rr(W64, dst, rhs);
        }
    }

    fn neg32(&mut self, dst: Gpr, src: Gpr) {
        self.mov_if_needed(W32, dst, src);
        self.assembler.neg(W32, dst);
    }

    fn count_leading_zeros32(&mut self, dst: Gpr, src: Gpr) {
        // NB: Without lzcnt, the assembler counts with bsr.
        self.assembler.bit_count(BitCount::Lzcnt, W32, dst, src);
    }

    fn set_high16(&mut self, dst: Gpr, src: Gpr, high: u16) {
        self.or64_imm(dst, src, u64::from(high) << 48);
    }

    fn byte_swap32(&mut self, dst: Gpr, src: Gpr) {
        // NB: The 32-bit bswap zero-extends, like the 32-bit move.
        self.mov_if_needed(W32, dst, src);
        self.assembler.bswap(W32, dst);
    }

    fn byte_swap64(&mut self, dst: Gpr, src: Gpr) {
        self.mov_if_needed(W64, dst, src);
        self.assembler.bswap(W64, dst);
    }

    fn shl32(&mut self, dst: Gpr, src: Gpr, amount: Gpr) {
        self.shift_register(ShiftX::Shl, W32, dst, src, amount);
    }

    fn shl32_imm(&mut self, dst: Gpr, src: Gpr, amount: u8) {
        // OPTIMIZATION: LEA takes the place of a move and a shift, but is longer than a shift alone.
        match amount {
            1 if dst != src => self.add(W32, dst, src, src),
            2 if dst != src => self.assembler.lea_scaled(W32, dst, src, Scale::Four),
            3 if dst != src => self.assembler.lea_scaled(W32, dst, src, Scale::Eight),
            _ => self.shift_imm(ShiftOp::Shl, W32, dst, src, amount),
        }
    }

    fn shl64(&mut self, dst: Gpr, src: Gpr, amount: Gpr) {
        self.shift_register(ShiftX::Shl, W64, dst, src, amount);
    }

    fn shl64_imm(&mut self, dst: Gpr, src: Gpr, amount: u8) {
        self.shift_imm(ShiftOp::Shl, W64, dst, src, amount);
    }

    fn shr32(&mut self, dst: Gpr, src: Gpr, amount: Gpr) {
        self.shift_register(ShiftX::Shr, W32, dst, src, amount);
    }

    fn shr32_imm(&mut self, dst: Gpr, src: Gpr, amount: u8) {
        self.shift_imm(ShiftOp::Shr, W32, dst, src, amount);
    }

    fn shr64_imm(&mut self, dst: Gpr, src: Gpr, amount: u8) {
        self.shift_imm(ShiftOp::Shr, W64, dst, src, amount);
    }

    fn sar32(&mut self, dst: Gpr, src: Gpr, amount: Gpr) {
        self.shift_register(ShiftX::Sar, W32, dst, src, amount);
    }

    fn sar32_imm(&mut self, dst: Gpr, src: Gpr, amount: u8) {
        self.shift_imm(ShiftOp::Sar, W32, dst, src, amount);
    }

    fn sar64_imm(&mut self, dst: Gpr, src: Gpr, amount: u8) {
        self.shift_imm(ShiftOp::Sar, W64, dst, src, amount);
    }

    // NB: Overflow branches do not macro-fuse with the arithmetic before them, so they keep only themselves within
    //     a branch window (see `BranchGroups::branch_group()`).
    fn branch_add32_overflow(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr, overflow: Label) {
        self.commutative(AluOp::Add, W32, dst, lhs, rhs);
        self.assembler.jcc(Cond::Overflow, overflow);
    }

    fn branch_add32_imm_overflow(&mut self, dst: Gpr, lhs: Gpr, imm: i32, overflow: Label) {
        self.with_imm32(AluOp::Add, W32, dst, lhs, imm);
        self.assembler.jcc(Cond::Overflow, overflow);
    }

    fn branch_sub32_overflow(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr, overflow: Label) {
        self.subtract(W32, dst, lhs, rhs);
        self.assembler.jcc(Cond::Overflow, overflow);
    }

    fn branch_sub32_imm_overflow(&mut self, dst: Gpr, lhs: Gpr, imm: i32, overflow: Label) {
        self.with_imm32(AluOp::Sub, W32, dst, lhs, imm);
        self.assembler.jcc(Cond::Overflow, overflow);
    }

    fn branch_mul32_imm_overflow(&mut self, dst: Gpr, lhs: Gpr, imm: i32, overflow: Label) {
        self.assembler.imul_rri(W32, dst, lhs, imm);
        self.assembler.jcc(Cond::Overflow, overflow);
    }

    fn branch_mul32_overflow(&mut self, dst: Gpr, lhs: Gpr, rhs: Gpr, overflow: Label) {
        self.mul32(dst, lhs, rhs);
        self.assembler.jcc(Cond::Overflow, overflow);
    }

    fn branch32(&mut self, condition: Condition, lhs: Gpr, rhs: Gpr, target: Label) {
        self.branch_group(|m| {
            m.assembler.cmp_rr(W32, lhs, rhs);
            m.assembler.jcc(condition_code(condition), target);
        });
    }

    fn branch32_unless_below_both(&mut self, value: Gpr, first: Gpr, second: Gpr, target: Label) {
        self.branch32(Condition::AboveOrEqual, value, first, target);
        self.branch32(Condition::AboveOrEqual, value, second, target);
    }

    fn branch32_imm(&mut self, condition: Condition, lhs: Gpr, imm: i32, target: Label) {
        self.branch_group(|m| {
            m.compare_imm(W32, lhs, i64::from(imm));
            m.assembler.jcc(condition_code(condition), target);
        });
    }

    fn branch64(&mut self, condition: Condition, lhs: Gpr, rhs: Gpr, target: Label) {
        self.branch_group(|m| {
            m.assembler.cmp_rr(W64, lhs, rhs);
            m.assembler.jcc(condition_code(condition), target);
        });
    }

    fn branch_if_stack_pointer_below(&mut self, limit: &Address, target: Label) {
        self.branch64_memory(Condition::Above, limit, RSP, target);
    }

    fn branch64_imm(&mut self, condition: Condition, lhs: Gpr, imm: i64, target: Label) {
        self.branch_group(|m| {
            m.compare_imm(W64, lhs, imm);
            m.assembler.jcc(condition_code(condition), target);
        });
    }

    fn extract_high16_for_compare(&mut self, dst: Gpr, value: Gpr) {
        // Only the low word matters, so a rotate saves the copy before a shift.
        self.assembler.rorx(W64, dst, value, 48);
    }

    fn branch_extracted_high16(&mut self, condition: Condition, extracted: Gpr, imm: u16, target: Label) {
        assert!(matches!(condition, Condition::Equal | Condition::NotEqual));
        let imm = i8::try_from(imm.cast_signed()).expect("the immediate fits in a byte");
        self.branch_group(|m| {
            m.assembler.cmp16_ri8(extracted, imm);
            m.assembler.jcc(condition_code(condition), target);
        });
    }

    fn branch_high32(&mut self, condition: Condition, value: Gpr, imm: u32, temp: Gpr, target: Label) {
        assert!(matches!(condition, Condition::Equal | Condition::NotEqual));
        self.assembler.rorx(W64, temp, value, 32);
        self.branch32_imm(condition, temp, imm.cast_signed(), target);
    }

    fn branch64_cell(&mut self, condition: Condition, lhs: Gpr, cell: CellConstant, target: Label) {
        let label = self.cell_constant(cell);
        self.branch_group(|m| {
            m.assembler.cmp_r_label(lhs, label);
            m.assembler.jcc(condition_code(condition), target);
        });
    }

    fn branch32_memory_imm(&mut self, condition: Condition, address: &Address, imm: i32, target: Label) {
        self.branch_group(|m| {
            m.assembler.cmp_mi(W32, address, imm);
            m.assembler.jcc(condition_code(condition), target);
        });
    }

    fn branch32_memory_cell(
        &mut self,
        condition: Condition,
        address: &Address,
        compressed: CompressedCell,
        target: Label,
    ) {
        let compressed = compressed.bits();
        self.branch_group(|m| {
            m.assembler.cmp_mi32(W32, address, compressed as i32);
            m.note_cell_immediate();
            m.assembler.jcc(condition_code(condition), target);
        });
    }

    fn branch32_cell(&mut self, condition: Condition, lhs: Gpr, compressed: CompressedCell, target: Label) {
        let compressed = compressed.bits();
        self.branch_group(|m| {
            m.assembler.cmp_ri32(W32, lhs, compressed as i32);
            m.note_cell_immediate();
            m.assembler.jcc(condition_code(condition), target);
        });
    }

    fn branch_test8_memory(&mut self, condition: Condition, address: &Address, mask: u8, target: Label) {
        debug_assert!(matches!(condition, Condition::Zero | Condition::NonZero));
        self.branch_group(|m| {
            m.assembler.test8_mi(address, mask);
            m.assembler.jcc(condition_code(condition), target);
        });
    }

    fn branch_test16_memory(&mut self, condition: Condition, address: &Address, mask: u16, target: Label) {
        debug_assert!(matches!(condition, Condition::Zero | Condition::NonZero));
        // NB: Instructions with a 16-bit immediate are slow to decode, so avoid them where one byte has all the bits.
        match mask.to_le_bytes() {
            [low, 0] => return self.branch_test8_memory(condition, address, low, target),
            [0, high] => {
                let high_byte = Address {
                    displacement: address.displacement + 1,
                    ..*address
                };
                return self.branch_test8_memory(condition, &high_byte, high, target);
            }
            _ => {}
        }
        self.branch_group(|m| {
            m.assembler.test16_mi(address, mask);
            m.assembler.jcc(condition_code(condition), target);
        });
    }

    fn branch8_memory_imm(&mut self, condition: Condition, address: &Address, imm: u8, target: Label) {
        // Both operands are zero-extended bytes, so their order is unsigned.
        let condition = match condition {
            Condition::LessThan | Condition::Negative => Condition::Below,
            Condition::LessThanOrEqual => Condition::BelowOrEqual,
            Condition::GreaterThan => Condition::Above,
            Condition::GreaterThanOrEqual | Condition::PositiveOrZero => Condition::AboveOrEqual,
            other => other,
        };
        self.branch_group(|m| {
            m.assembler.cmp8_mi(address, imm);
            m.assembler.jcc(condition_code(condition), target);
        });
    }

    fn branch16_memory_imm(&mut self, condition: Condition, address: &Address, imm: u16, target: Label) {
        // NB: 16-bit compares only see the low 16 bits, so a sign-extended
        //     imm8 matches the zero-extended value if it has the same bits.
        match i8::try_from(imm as i16) {
            Ok(imm8) if matches!(condition, Condition::Equal | Condition::NotEqual) => self.branch_group(|m| {
                m.assembler.cmp16_mi8(address, imm8);
                m.assembler.jcc(condition_code(condition), target);
            }),
            _ => {
                self.assembler.movzx16_rm(SCRATCH, address);
                self.branch32_imm(condition, SCRATCH, i32::from(imm), target);
            }
        }
    }

    fn branch32_memory(&mut self, condition: Condition, address: &Address, rhs: Gpr, target: Label) {
        self.branch_group(|m| {
            m.assembler.cmp_mr(W32, address, rhs);
            m.assembler.jcc(condition_code(condition), target);
        });
    }

    fn branch64_memory(&mut self, condition: Condition, address: &Address, rhs: Gpr, target: Label) {
        self.branch_group(|m| {
            m.assembler.cmp_mr(W64, address, rhs);
            m.assembler.jcc(condition_code(condition), target);
        });
    }

    fn branch64_memory_imm(&mut self, condition: Condition, address: &Address, imm: i64, target: Label) {
        let Ok(imm) = i32::try_from(imm) else {
            self.move_imm64(SCRATCH, imm as u64);
            self.branch64_memory(condition, address, SCRATCH, target);
            return;
        };
        self.branch_group(|m| {
            m.assembler.cmp_mi(W64, address, imm);
            m.assembler.jcc(condition_code(condition), target);
        });
    }

    fn branch_test32(&mut self, condition: Condition, value: Gpr, mask: u32, target: Label) {
        self.branch_group(|m| {
            m.test_mask(W32, value, u64::from(mask));
            m.assembler.jcc(condition_code(condition), target);
        });
    }

    fn branch_test32_register(&mut self, condition: Condition, value: Gpr, mask: Gpr, target: Label) {
        self.branch_group(|m| {
            m.assembler.test_rr(W32, value, mask);
            m.assembler.jcc(condition_code(condition), target);
        });
    }

    fn branch_test64(&mut self, condition: Condition, value: Gpr, mask: u64, target: Label) {
        if i32::try_from(mask as i64).is_err() {
            self.pool.check_plain_bits(mask);
            let label = self.constant(mask);
            self.branch_group(|m| {
                m.assembler.test_label_r(label, value);
                m.assembler.jcc(condition_code(condition), target);
            });
            return;
        }
        self.branch_group(|m| {
            m.test_mask(W64, value, mask);
            m.assembler.jcc(condition_code(condition), target);
        });
    }

    fn compare32_set(&mut self, condition: Condition, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.assembler.cmp_rr(W32, lhs, rhs);
        self.set_condition(condition_code(condition), dst);
    }

    fn compare32_imm_set(&mut self, condition: Condition, dst: Gpr, lhs: Gpr, imm: i32) {
        self.compare_imm(W32, lhs, i64::from(imm));
        self.set_condition(condition_code(condition), dst);
    }

    fn compare64_set(&mut self, condition: Condition, dst: Gpr, lhs: Gpr, rhs: Gpr) {
        self.assembler.cmp_rr(W64, lhs, rhs);
        self.set_condition(condition_code(condition), dst);
    }

    fn compare64_imm_set(&mut self, condition: Condition, dst: Gpr, lhs: Gpr, imm: i64) {
        self.compare_imm(W64, lhs, imm);
        self.set_condition(condition_code(condition), dst);
    }

    fn select32(&mut self, condition: Condition, lhs: Gpr, rhs: Gpr, dst: Gpr, if_true: Gpr, if_false: Gpr) {
        let cond = condition_code(condition);
        self.assembler.cmp_rr(W32, lhs, rhs);
        if dst == if_true {
            self.assembler.cmovcc(cond.invert(), W32, dst, if_false);
        } else {
            // A plain mov does not change the flags.
            self.mov_if_needed(W32, dst, if_false);
            self.assembler.cmovcc(cond, W32, dst, if_true);
        }
    }

    fn jump(&mut self, target: Label) {
        self.assembler.jmp_unless_next(target);
    }

    fn jump_through_table(&mut self, value: Gpr, first: i32, targets: &[Label], otherwise: Label) {
        let table = self.pool.jump_table(self.assembler.buffer_mut(), targets);
        self.add32_imm(SCRATCH, value, first.wrapping_neg());
        self.branch32_imm(Condition::AboveOrEqual, SCRATCH, targets.len() as i32, otherwise);
        self.assembler.lea_label(SCRATCH2, table);
        // NB: This clears the upper half of the register, like every 32-bit operation.
        self.assembler
            .mov_rm(W32, SCRATCH, &Address::indexed(SCRATCH2, SCRATCH, Scale::Four, 0));
        self.assembler.sub_rr(W64, SCRATCH2, SCRATCH);
        self.assembler.jmp_r(SCRATCH2);
    }

    fn jump_passing_index(&mut self, index: u32, target: Label) {
        self.move_imm32(SCRATCH, index);
        self.jump(target);
    }

    fn jumps_passing_indices(
        &mut self,
        labels: &[Label],
        first_index: u32,
        target: Label,
        bound: &mut dyn FnMut(&mut Self, usize),
    ) {
        /// The longest table whose jumps all reach the code before it with 8-bit displacements.
        const MAX_TABLE_LENGTH: usize = 21;
        /// The code before a table takes more bytes than shorter tables save.
        const MIN_TABLE_LENGTH: usize = 4;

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
            // OPTIMIZATION: Each label gets a move of its position in the table and a short jump back.
            let find_index = self.new_label();
            self.bind(find_index);
            self.assembler.movzx8_rr(SCRATCH, SCRATCH);
            self.add32_imm(SCRATCH, SCRATCH, first as i32);
            self.assembler.jmp(target);
            for (index, label) in (0..).zip(table) {
                self.bind(*label);
                bound(self, position);
                self.assembler.mov8_ri(SCRATCH, index);
                self.assembler.jmp(find_index);
                position += 1;
            }
        }
    }

    fn store_passed_index(&mut self, address: &StoreAddress) {
        self.store32(address, SCRATCH);
    }

    fn call(&mut self, target: Label) {
        self.pool.note_call();
        self.assembler.call(target);
    }

    fn call_register(&mut self, target: Gpr) {
        self.pool.note_call();
        self.assembler.call_r(target);
    }

    fn call_absolute(&mut self, address: u64) {
        self.pool.note_call();
        let label = self.constant(address);
        self.assembler.call_label_indirect(label);
    }

    fn jump_absolute(&mut self, address: u64) {
        let label = self.constant(address);
        self.assembler.jmp_label_indirect(label);
    }

    fn call_with_result_pointer(&mut self, target: Gpr, argument: Gpr) {
        self.pool.note_call();
        // NB: The Windows calling convention has its own argument registers, and has the caller leave 32 bytes of
        //     stack above the return address for the callee to use.
        let (registers, home) = if cfg!(windows) {
            ([RCX, RDX], 32)
        } else {
            ([RDI, RSI], 0)
        };
        self.allocate_stack(i64::from(home) + 16);
        self.assembler.lea(W64, registers[0], &Address::new(RSP, home));
        self.assembler.mov_rr(W64, registers[1], argument);
        self.assembler.call_r(target);
        self.assembler.mov_rm(W64, RAX, &Address::new(RSP, home));
        self.assembler.mov_rm(W64, RDX, &Address::new(RSP, home + 8));
        self.assembler.add_ri(W64, RSP, home + 16);
    }

    fn ret(&mut self) {
        self.assembler.ret();
    }

    fn move_double(&mut self, dst: Fpr, src: Fpr) {
        if dst != src {
            self.assembler.movapd_rr(dst, src);
        }
    }

    fn move_double_imm(&mut self, dst: Fpr, value: f64) {
        let bits = value.to_bits();
        if bits == 0 {
            self.assembler.xorpd(dst, dst);
        } else {
            let label = self.constant(bits);
            self.assembler.movsd_r_label(dst, label);
        }
    }

    fn move_gpr_to_double(&mut self, dst: Fpr, src: Gpr) {
        self.assembler.movq_xr(dst, src);
    }

    fn move_double_to_gpr(&mut self, dst: Gpr, src: Fpr) {
        self.assembler.movq_rx(dst, src);
    }

    fn move_float_bits_to_double(&mut self, dst: Fpr, src: Gpr) {
        self.assembler.movd_xr(dst, src);
        self.assembler.cvtss2sd(dst, dst);
    }

    fn move_double_as_float_bits(&mut self, dst: Gpr, src: Fpr) {
        self.assembler.cvtsd2ss(FP_SCRATCH, src);
        self.assembler.movd_rx(dst, FP_SCRATCH);
    }

    fn add_double(&mut self, dst: Fpr, lhs: Fpr, rhs: Fpr) {
        self.double_operation(Assembler::addsd, true, dst, lhs, rhs);
    }

    fn sub_double(&mut self, dst: Fpr, lhs: Fpr, rhs: Fpr) {
        self.double_operation(Assembler::subsd, false, dst, lhs, rhs);
    }

    fn mul_double(&mut self, dst: Fpr, lhs: Fpr, rhs: Fpr) {
        self.double_operation(Assembler::mulsd, true, dst, lhs, rhs);
    }

    fn div_double(&mut self, dst: Fpr, lhs: Fpr, rhs: Fpr) {
        self.double_operation(Assembler::divsd, false, dst, lhs, rhs);
    }

    fn min_double(&mut self, dst: Fpr, lhs: Fpr, rhs: Fpr) {
        self.min_or_max_double(Extreme::Min, dst, lhs, rhs);
    }

    fn max_double(&mut self, dst: Fpr, lhs: Fpr, rhs: Fpr) {
        self.min_or_max_double(Extreme::Max, dst, lhs, rhs);
    }

    fn sqrt_double(&mut self, dst: Fpr, src: Fpr) {
        self.assembler.sqrtsd(dst, src);
    }

    fn floor_double(&mut self, dst: Fpr, src: Fpr) {
        self.assembler.roundsd(dst, src, 0b1001);
    }

    fn ceil_double(&mut self, dst: Fpr, src: Fpr) {
        self.assembler.roundsd(dst, src, 0b1010);
    }

    fn trunc_double(&mut self, dst: Fpr, src: Fpr) {
        self.assembler.roundsd(dst, src, 0b1011);
    }

    fn round_double_to_float(&mut self, dst: Fpr, src: Fpr) {
        self.assembler.cvtsd2ss(dst, src);
        self.assembler.cvtss2sd(dst, dst);
    }

    fn round_double_to_half(&mut self, dst: Fpr, src: Fpr) {
        // NB: x86-64 has no conversion of a double to a half (only of a float,
        //     which would round twice), so this rounds the magnitude to a
        //     multiple of its half quantum: 2^(e - 10) for the exponent e of
        //     the magnitude, and 2^-24 (the quantum of subnormal halves) below
        //     the smallest normal half, 2^-14. Scaling by a power of two is
        //     exact; only roundsd rounds, to the nearest integer, ties to
        //     even. Infinities and NaN get a finite quantum and stay what they
        //     are.
        self.assembler.movq_rx(SCRATCH, src);
        let label = self.constant(!(1 << 63));
        self.assembler.movsd_r_label(FP_SCRATCH, label);
        self.assembler.andpd(FP_SCRATCH, src);
        let label = self.constant(2f64.powi(-14).to_bits());
        self.assembler.movsd_r_label(dst, label);
        self.assembler.maxsd(dst, FP_SCRATCH);
        self.assembler.movq_rx(SCRATCH2, dst);
        self.assembler.shr_ri(W64, SCRATCH2, 52);
        self.assembler.sub_ri(W64, SCRATCH2, 10);
        self.assembler.shl_ri(W64, SCRATCH2, 52);
        self.assembler.movq_xr(dst, SCRATCH2);
        self.assembler.divsd(FP_SCRATCH, dst);
        self.assembler.roundsd(FP_SCRATCH, FP_SCRATCH, 0b1000);
        self.assembler.mulsd(FP_SCRATCH, dst);
        // NB: Rounded magnitudes above the largest finite half, 65504, are at
        //     least 2^16, which overflow to infinity when scaled by 2^1008;
        //     the others scale there and back exactly.
        let label = self.constant(2f64.powi(1008).to_bits());
        self.assembler.movsd_r_label(dst, label);
        self.assembler.mulsd(FP_SCRATCH, dst);
        let label = self.constant(2f64.powi(-1008).to_bits());
        self.assembler.movsd_r_label(dst, label);
        self.assembler.mulsd(FP_SCRATCH, dst);
        self.assembler.shr_ri(W64, SCRATCH, 63);
        self.assembler.shl_ri(W64, SCRATCH, 63);
        self.assembler.movq_rx(SCRATCH2, FP_SCRATCH);
        self.assembler.or_rr(W64, SCRATCH2, SCRATCH);
        self.assembler.movq_xr(dst, SCRATCH2);
    }

    fn neg_double(&mut self, dst: Fpr, src: Fpr) {
        let label = self.constant(1 << 63);
        self.assembler.movsd_r_label(FP_SCRATCH, label);
        self.move_double(dst, src);
        self.assembler.xorpd(dst, FP_SCRATCH);
    }

    fn abs_double(&mut self, dst: Fpr, src: Fpr) {
        let label = self.constant(!(1 << 63));
        self.assembler.movsd_r_label(FP_SCRATCH, label);
        self.move_double(dst, src);
        self.assembler.andpd(dst, FP_SCRATCH);
    }

    fn convert_int32_to_double(&mut self, dst: Fpr, src: Gpr) {
        self.convert_integer_to_double(W32, dst, src);
    }

    fn convert_int64_to_double(&mut self, dst: Fpr, src: Gpr) {
        self.convert_integer_to_double(W64, dst, src);
    }

    fn branch_convert_double_to_int32_or_nan(&mut self, dst: Gpr, src: Fpr, fail: Label, nan: Label) {
        self.assembler.cvttsd2si(W32, dst, src);
        // CVTSI2SD preserves the upper half of the destination. Take it from the original
        // double, which the integer already depends on, to avoid a dependency on FP_SCRATCH.
        self.assembler.vcvtsi2s(Precision::Double, W32, FP_SCRATCH, src, dst);
        self.assembler.ucomisd(FP_SCRATCH, src);
        // Unordered operands set the zero flag too, so only ordered ones are not equal.
        self.assembler.jcc(Cond::NotEqual, fail);
        self.assembler.jcc(Cond::Parity, nan);
        let done = self.assembler.new_label();
        self.branch_group(|m| {
            m.assembler.test_rr(W32, dst, dst);
            m.assembler.jcc(Cond::NotEqual, done);
        });
        self.assembler.movmskpd(SCRATCH, src);
        self.branch_group(|m| {
            m.assembler.test_ri(W32, SCRATCH, 1);
            m.assembler.jcc(Cond::NotEqual, fail);
        });
        self.assembler.bind(done);
    }

    fn truncate_double_to_int64(&mut self, dst: Gpr, src: Fpr) {
        self.assembler.cvttsd2si(W64, dst, src);
    }

    fn branch_double_to_int32_modular(&mut self, dst: Gpr, src: Fpr, large: Label) -> bool {
        // NB: Conversions that fail give the smallest int64, the only one from which subtracting 1 overflows.
        self.assembler.cvttsd2si(W64, dst, src);
        self.assembler.cmp_ri(W64, dst, 1);
        self.assembler.jcc(Cond::Overflow, large);
        self.assembler.mov_rr(W32, dst, dst);
        true
    }

    fn branch_double(&mut self, condition: DoubleCondition, lhs: Fpr, rhs: Fpr, target: Label) {
        match double_flags(condition) {
            DoubleFlags::Single { swap, cond } => {
                self.compare_doubles(swap, lhs, rhs);
                self.assembler.jcc(cond, target);
            }
            DoubleFlags::Both(first, second) => {
                let skip = self.assembler.new_label();
                self.compare_doubles(false, lhs, rhs);
                self.assembler.jcc(second.invert(), skip);
                self.assembler.jcc(first, target);
                self.assembler.bind(skip);
            }
            DoubleFlags::Either(first, second) => {
                self.compare_doubles(false, lhs, rhs);
                self.assembler.jcc(second, target);
                self.assembler.jcc(first, target);
            }
        }
    }

    fn compare_double_set(&mut self, condition: DoubleCondition, dst: Gpr, lhs: Fpr, rhs: Fpr) {
        match double_flags(condition) {
            DoubleFlags::Single { swap, cond } => {
                self.compare_doubles(swap, lhs, rhs);
                self.set_condition(cond, dst);
            }
            DoubleFlags::Both(first, second) => {
                self.compare_doubles(false, lhs, rhs);
                self.assembler.setcc(first, dst);
                self.assembler.setcc(second, SCRATCH);
                self.assembler.and_rr(W32, dst, SCRATCH);
                self.assembler.movzx8_rr(dst, dst);
            }
            DoubleFlags::Either(first, second) => {
                self.compare_doubles(false, lhs, rhs);
                self.assembler.setcc(first, dst);
                self.assembler.setcc(second, SCRATCH);
                self.assembler.or_rr(W32, dst, SCRATCH);
                self.assembler.movzx8_rr(dst, dst);
            }
        }
    }

    fn frame(saved_gprs: GprSet, saved_fprs: FprSet, locals_size: u32) -> MachineFrame {
        let saved_gprs = saved_gprs.without(RSP).without(RBP);
        let pushed = 8 * saved_gprs.len() as u32;
        let fpr_area = 8 * saved_fprs.len() as u32;
        // After `push rbp` the stack is 16-byte aligned; keep it that way.
        let mut locals_size = locals_size.next_multiple_of(8);
        if !(pushed + fpr_area + locals_size).is_multiple_of(16) {
            locals_size += 8;
        }
        MachineFrame {
            saved_gprs,
            saved_fprs,
            locals_size,
            caller_stack_offset: locals_size + fpr_area + pushed + 16,
        }
    }

    fn emit_prologue(&mut self, frame: &MachineFrame) {
        self.assembler.push(RBP);
        self.assembler.mov_rr(W64, RBP, RSP);
        for register in frame.saved_gprs.iter() {
            self.assembler.push(register);
        }
        let reserved = Self::reserved_frame_bytes(frame);
        if reserved != 0 {
            self.assembler.sub_ri(W64, RSP, reserved as i32);
        }
        // NB: The saved registers are within a page of the pushes, which touched the stack.
        for (i, register) in frame.saved_fprs.iter().enumerate() {
            let offset = frame.locals_size + 8 * i as u32;
            self.assembler.movsd_mr(&Address::new(RSP, offset as i32), register);
        }
        let reserved = reserved as i32;
        if needs_stack_probes(reserved) {
            // NB: The pushes touched the stack down to where the reserved part starts.
            self.assembler.lea(W64, SCRATCH, &Address::new(RSP, reserved));
            self.assembler.probe_stack(SCRATCH, RSP, Some(reserved));
        }
    }

    fn emit_epilogue(&mut self, frame: &MachineFrame) {
        for (i, register) in frame.saved_fprs.iter().enumerate() {
            let offset = frame.locals_size + 8 * i as u32;
            self.assembler.movsd_rm(register, &Address::new(RSP, offset as i32));
        }
        let reserved = Self::reserved_frame_bytes(frame);
        if reserved != 0 {
            self.assembler.add_ri(W64, RSP, reserved as i32);
        }
        for register in frame.saved_gprs.iter().rev() {
            self.assembler.pop(register);
        }
        self.assembler.pop(RBP);
    }

    fn atomic_load32(&mut self, size: u32, dst: Gpr, address: &Address) {
        // NB: Plain loads are sequentially consistent with the locked stores and read-modify-writes below.
        self.load_zero_extended(size, dst, address);
    }

    fn atomic_store32(&mut self, size: u32, address: &StoreAddress, src: Gpr) {
        let address = &self.store_target(address);
        // NB: An exchange is locked, which keeps later loads after the store, as sequential consistency requires.
        self.assembler.mov_rr(W64, SCRATCH2, src);
        self.assembler.xchg_mr(size, address, SCRATCH2);
    }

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
        let alu = match op {
            AtomicOperation::Add | AtomicOperation::Sub => {
                self.assembler.mov_rr(W32, old, operand);
                if op == AtomicOperation::Sub {
                    self.assembler.neg(W32, old);
                }
                self.assembler.lock_xadd(size, address, old);
                self.zero_extend(size, old, old);
                return;
            }
            AtomicOperation::Exchange => {
                self.assembler.mov_rr(W32, old, operand);
                self.assembler.xchg_mr(size, address, old);
                self.zero_extend(size, old, old);
                return;
            }
            AtomicOperation::And => AluOp::And,
            AtomicOperation::Or => AluOp::Or,
            AtomicOperation::Xor => AluOp::Xor,
        };
        // A compare-exchange loop, until no other thread changed the location in between. Its new value is in `temp`,
        // or in `old` where `temp` is rax.
        self.assembler.lea(W64, SCRATCH, address);
        let location = Address::new(SCRATCH, 0);
        self.borrow_rax(size, old, |this, saved| {
            let operand = if operand == RAX { saved } else { operand };
            let new = if temp == RAX { old } else { temp };
            this.load_zero_extended(size, RAX, &location);
            let retry = this.assembler.new_label();
            this.assembler.bind(retry);
            this.assembler.mov_rr(W32, new, RAX);
            this.assembler.alu_rr(alu, W32, new, operand);
            this.assembler.lock_cmpxchg(size, &location, new);
            this.assembler.jcc(Cond::NotEqual, retry);
        });
    }

    fn atomic_compare_exchange32(
        &mut self,
        size: u32,
        old: Gpr,
        address: &StoreAddress,
        expected: Gpr,
        replacement: Gpr,
        _temp: Gpr,
    ) {
        let address = &self.store_target(address);
        self.assembler.lea(W64, SCRATCH, address);
        self.borrow_rax(size, old, |this, saved| {
            let replacement = if replacement == RAX { saved } else { replacement };
            // NB: Only the low `size` bytes of rax are compared.
            if expected != RAX {
                this.assembler.mov_rr(W64, RAX, expected);
            }
            this.assembler
                .lock_cmpxchg(size, &Address::new(SCRATCH, 0), replacement);
        });
    }

    fn spin_loop_hint(&mut self) {
        self.assembler.pause();
    }

    fn allocate_stack(&mut self, bytes: i64) {
        // NB: The prologue may have moved the stack pointer without touching where it ended up.
        self.assembler.mov_rm(W32, SCRATCH, &Address::new(RSP, 0));
        let size = i32::try_from(bytes).expect("stack allocations are smaller than 2 GiB");
        if needs_stack_probes(size) {
            self.assembler.mov_rr(W64, SCRATCH2, RSP);
            self.assembler.lea(W64, SCRATCH, &Address::new(RSP, -size));
            self.assembler.probe_stack(SCRATCH2, SCRATCH, Some(size));
            self.assembler.mov_rr(W64, RSP, SCRATCH);
            return;
        }
        self.sub64_imm(RSP, RSP, bytes);
    }
}
