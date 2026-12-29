/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::super::Condition;
use super::super::PortableMacroAssembler;
use super::super::Width::W32;
use super::super::Width::W64;
use super::super::disassembler;
use super::super::disassembler::assert_encodings;
use super::*;

fn bytes(emit: impl FnOnce(&mut Assembler)) -> Vec<u8> {
    let (mut code, work) = (crate::asm::test_code(), crate::asm::test_work());
    let mut assembler = Assembler::new(&mut code, &work);
    emit(&mut assembler);
    assembler.finish().unwrap().to_vec()
}

fn word_at(code: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(code[offset..offset + 4].try_into().unwrap())
}

const NOP: u32 = 0xd503_201f;

#[test]
fn move_wide_immediates() {
    assert_encodings!(Assembler, disassembler::aarch64, {
        "mov x0, #0x1234" => |a| a.movz(W64, X0, 0x1234, 0);
        "mov w1, #-0x10000" => |a| a.movz(W32, X1, 0xffff, 16);
        "mov x2, #0x123400000000" => |a| a.movz(W64, X2, 0x1234, 32);
        "mov x2, #-0x1" => |a| a.movn(W64, X2, 0, 0);
        "mov w3, #-0x1235" => |a| a.movn(W32, X3, 0x1234, 0);
        "movk x4, #0xbeef, lsl #0x30" => |a| a.movk(W64, X4, 0xbeef, 48);
        "movk w5, #0x1, lsl #0x10" => |a| a.movk(W32, X5, 1, 16);
        "mov x0, x1" => |a| a.mov(W64, X0, X1);
        "mov w0, w30" => |a| a.mov(W32, X0, X30);
        "mov sp, x29" => |a| a.mov_sp(SP, X29);
        "mov x29, sp" => |a| a.mov_sp(X29, SP);
        "mov x0, #0x0" => |a| a.mov_imm(W64, X0, 0);
        "mov x0, #-0x1" => |a| a.mov_imm(W64, X0, u64::MAX);
        "mov w0, #-0x1" => |a| a.mov_imm(W32, X0, u64::MAX);
        "mov x0, #0x9abc; movk x0, #0x5678, lsl #0x10; movk x0, #0x1234, lsl #0x20" => |a| a.mov_imm(W64, X0, 0x1234_5678_9abc);
        "mov x0, #-0x1235; movk x0, #0x0, lsl #0x30" => |a| a.mov_imm(W64, X0, 0x0000_ffff_ffff_edcb);
        "mov x7, #-0xff00ff00ff0100" => |a| a.mov_imm(W64, X7, 0xff00_ff00_ff00_ff00);
    });
}

/// The value a sequence of MOVZ/MOVN/MOVK/ORR-immediate instructions leaves
/// in its destination register.
fn emulate_materialization(code: &[u8], width: Width) -> u64 {
    let mut value = 0u64;
    for chunk in code.chunks(4) {
        let word = u32::from_le_bytes(chunk.try_into().unwrap());
        assert_eq!(word >> 31, if width == W64 { 1 } else { 0 });
        match (word >> 23) & 0x3f {
            0b100101 => {
                let shift = 16 * ((word >> 21) & 3);
                let imm = u64::from((word >> 5) & 0xffff) << shift;
                value = match (word >> 29) & 3 {
                    0 => !imm,
                    2 => imm,
                    3 => (value & !(0xffff << shift)) | imm,
                    _ => panic!("unexpected move wide {word:#x}"),
                };
            }
            0b100100 => {
                assert_eq!((word >> 29) & 3, 1, "not an orr");
                assert_eq!((word >> 5) & 31, 31, "orr not from zr");
                value = decode_bit_masks((word >> 22) & 1, (word >> 10) & 0x3f, (word >> 16) & 0x3f, width).unwrap();
            }
            _ => panic!("unexpected instruction {word:#x}"),
        }
    }
    match width {
        W32 => value & 0xffff_ffff,
        W64 => value,
    }
}

#[test]
fn materialized_immediates_have_the_right_value() {
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        // xorshift64*
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        state.wrapping_mul(0x2545_f491_4f6c_dd1d)
    };
    let mut values = vec![0, 1, u64::MAX, 0xffff, 0xffff_0000, 1 << 63, 0x5555_5555_5555_5555];
    for _ in 0..20000 {
        let random = next();
        // Bias toward halfwords of all zeros or all ones.
        let mask = next();
        let mut value = random;
        for i in 0..4 {
            match (mask >> (8 * i)) & 3 {
                0 => value &= !(0xffff << (16 * i)),
                1 => value |= 0xffff << (16 * i),
                _ => {}
            }
        }
        values.push(value);
    }
    for value in values {
        for width in [W32, W64] {
            let code = bytes(|a| a.mov_imm(width, X9, value));
            let expected = if width == W32 { value & 0xffff_ffff } else { value };
            assert_eq!(emulate_materialization(&code, width), expected, "{value:#x} {width:?}");
            assert!(
                code.len() <= width.bits() as usize / 4,
                "{value:#x} took {} bytes",
                code.len()
            );
        }
    }
}

#[test]
fn add_and_subtract() {
    assert_encodings!(Assembler, disassembler::aarch64, {
        "add x0, x1, #0xfff" => |a| a.add_imm(W64, X0, X1, 4095, false);
        "add x0, x1, #0x1, lsl #0xc" => |a| a.add_imm(W64, X0, X1, 1, true);
        "add sp, sp, #0x10" => |a| a.add_imm(W64, SP, SP, 16, false);
        "sub w0, w1, #0x1" => |a| a.sub_imm(W32, X0, X1, 1, false);
        "sub sp, sp, #0x20" => |a| a.sub_imm(W64, SP, SP, 32, false);
        "adds x0, x1, #0x1" => |a| a.adds_imm(W64, X0, X1, 1, false);
        "subs w2, w3, #0x0" => |a| a.subs_imm(W32, X2, X3, 0, false);
        "cmp x0, #0x2a" => |a| a.cmp_imm(W64, X0, 42, false);
        "cmp sp, #0x0" => |a| a.cmp_imm(W64, SP, 0, false);
        "cmn w5, #0x7" => |a| a.cmn_imm(W32, X5, 7, false);
        "add x0, x1, x2" => |a| a.add(W64, X0, X1, X2, Shift::Lsl, 0);
        "add x0, x1, x2, lsl #0x3" => |a| a.add(W64, X0, X1, X2, Shift::Lsl, 3);
        "sub w0, w1, w2, asr #0x1f" => |a| a.sub(W32, X0, X1, X2, Shift::Asr, 31);
        "adds x0, x1, x2" => |a| a.adds(W64, X0, X1, X2, Shift::Lsl, 0);
        "subs x0, x1, x2, lsr #0x1" => |a| a.subs(W64, X0, X1, X2, Shift::Lsr, 1);
        "cmp x0, x1" => |a| a.cmp(W64, X0, X1);
        "neg x0, x1" => |a| a.neg(W64, X0, X1);
        "add x16, sp, x16" => |a| a.add_extended(W64, X16, SP, X16, Extend::Uxtx, 0);
        "add x0, x1, w2, sxtw #0x2" => |a| a.add_extended(W64, X0, X1, X2, Extend::Sxtw, 2);
        "sub sp, sp, x17" => |a| a.sub_extended(W64, SP, SP, X17, Extend::Uxtx, 0);
        "cmp x17, w17, sxtw" => |a| a.subs_extended(W64, XZR, X17, X17, Extend::Sxtw, 0);
    });
}

#[test]
fn logical_operations() {
    assert_encodings!(Assembler, disassembler::aarch64, {
        "and x1, x2, #0xff00" => |a| a.and_imm(W64, X1, X2, 0xff00);
        "orr w0, w1, #0x55555555" => |a| a.orr_imm(W32, X0, X1, 0x5555_5555);
        "eor x3, x4, #0x8000000000000000" => |a| a.eor_imm(W64, X3, X4, 1 << 63);
        "ands x0, x1, #0x1" => |a| a.ands_imm(W64, X0, X1, 1);
        "tst x0, #0xffff000000000000" => |a| a.tst_imm(W64, X0, 0xffff_0000_0000_0000);
        "tst w0, #0x7" => |a| a.tst_imm(W32, X0, 7);
        "and sp, x0, #0xfffffffffffffff0" => |a| a.and_imm(W64, SP, X0, !0xf);
        "and x0, x1, x2" => |a| a.and(W64, X0, X1, X2, Shift::Lsl, 0);
        "orr w0, w1, w2" => |a| a.orr(W32, X0, X1, X2, Shift::Lsl, 0);
        "orn x0, x1, x2" => |a| a.orn(W64, X0, X1, X2, Shift::Lsl, 0);
        "eor x0, x1, x2, ror #0x7" => |a| a.eor(W64, X0, X1, X2, Shift::Ror, 7);
        "ands w0, w1, w2" => |a| a.ands(W32, X0, X1, X2, Shift::Lsl, 0);
        "tst x0, x1" => |a| a.tst(W64, X0, X1);
        "mvn x0, x1" => |a| a.mvn(W64, X0, X1);
    });
}

/// DecodeBitMasks from the Arm ARM, for immediates.
fn decode_bit_masks(n: u32, imms: u32, immr: u32, width: Width) -> Option<u64> {
    let combined = (n << 6) | (!imms & 0x3f);
    if combined == 0 {
        return None;
    }
    let length = 31 - combined.leading_zeros();
    if length < 1 {
        return None;
    }
    let size = 1u32 << length;
    if size > width.bits() {
        return None;
    }
    let levels = size - 1;
    let s = imms & levels;
    let r = immr & levels;
    if s == levels {
        return None;
    }
    let ones = (1u64 << (s + 1)) - 1;
    let element = if size == 64 {
        ones.rotate_right(r)
    } else {
        let mask = (1u64 << size) - 1;
        ((ones >> r) | (ones << ((size - r) % size))) & mask
    };
    let mut value = 0;
    let mut position = 0;
    while position < width.bits() {
        value |= element << position;
        position += size;
    }
    Some(value)
}

#[test]
fn logical_immediates_round_trip_exhaustively() {
    for (width, expected_count) in [(W64, 5334), (W32, 1302)] {
        let mut values = std::collections::BTreeSet::new();
        for n in 0..2 {
            for immr in 0..64 {
                for imms in 0..64 {
                    let Some(value) = decode_bit_masks(n, imms, immr, width) else {
                        continue;
                    };
                    values.insert(value);
                    let encoding = encode_logical_immediate(value, width)
                        .unwrap_or_else(|| panic!("{value:#x} should be encodable for {width:?}"));
                    let decoded = decode_bit_masks(encoding >> 12, encoding & 0x3f, (encoding >> 6) & 0x3f, width);
                    assert_eq!(decoded, Some(value), "{value:#x} {width:?} encoded as {encoding:#x}");
                }
            }
        }
        assert_eq!(values.len(), expected_count);

        // Everything else is rejected.
        let mut state = 0x1234_5678_9abc_def1u64;
        for _ in 0..100_000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let value = if width == W32 { state & 0xffff_ffff } else { state };
            assert_eq!(
                encode_logical_immediate(value, width).is_some(),
                values.contains(&value)
            );
        }
    }
    assert_eq!(encode_logical_immediate(0, W64), None);
    assert_eq!(encode_logical_immediate(u64::MAX, W64), None);
    assert_eq!(encode_logical_immediate(0xffff_ffff, W32), None);
    assert_eq!(encode_logical_immediate(0x1_0000_0000, W32), None);
    assert_eq!(encode_logical_immediate(0x1234, W64), None);
    assert_eq!(encode_logical_immediate(0xffff_ffff, W64).map(|_| ()), Some(()));
}

#[test]
#[should_panic(expected = "is not a valid 64-bit logical immediate")]
fn unencodable_logical_immediate_is_rejected() {
    bytes(|a| a.and_imm(W64, X0, X1, 0x1234));
}

#[test]
fn shifts_and_bitfields() {
    assert_encodings!(Assembler, disassembler::aarch64, {
        "lsl x0, x1, #0x3" => |a| a.lsl_imm(W64, X0, X1, 3);
        "lsl w0, w1, #0x1f" => |a| a.lsl_imm(W32, X0, X1, 31);
        "lsr x0, x1, #0x3f" => |a| a.lsr_imm(W64, X0, X1, 63);
        "asr w2, w3, #0x1" => |a| a.asr_imm(W32, X2, X3, 1);
        "lsl x0, x1, x2" => |a| a.lsl(W64, X0, X1, X2);
        "lsr w0, w1, w2" => |a| a.lsr(W32, X0, X1, X2);
        "asr x0, x1, x2" => |a| a.asr(W64, X0, X1, X2);
        "ror w0, w1, w2" => |a| a.ror(W32, X0, X1, X2);
        "sdiv w0, w1, w2" => |a| a.sdiv(W32, X0, X1, X2);
        "udiv x0, x1, x2" => |a| a.udiv(W64, X0, X1, X2);
        "sxtw x0, w1" => |a| a.sxtw(X0, X1);
        "sxtb x0, w1" => |a| a.sxtb(W64, X0, X1);
        "sxth w0, w1" => |a| a.sxth(W32, X0, X1);
        "ubfx x0, x1, #0x4, #0x8" => |a| a.ubfm(W64, X0, X1, 4, 11);
        "sbfiz x0, x1, #0x4, #0x4" => |a| a.sbfm(W64, X0, X1, 60, 3);
    });
}

#[test]
fn multiplication() {
    assert_encodings!(Assembler, disassembler::aarch64, {
        "mul w0, w1, w2" => |a| a.mul(W32, X0, X1, X2);
        "mul x0, x1, x2" => |a| a.mul(W64, X0, X1, X2);
        "madd x0, x1, x2, x3" => |a| a.madd(W64, X0, X1, X2, X3);
        "msub w0, w1, w2, w3" => |a| a.msub(W32, X0, X1, X2, X3);
        "smull x0, w1, w2" => |a| a.smull(X0, X1, X2);
        "cmp x17, w17, sxtw" => |a| a.check_smull_overflow(X17);
    });
}

#[test]
fn conditional_select_and_condition_codes() {
    assert_encodings!(Assembler, disassembler::aarch64, {
        "csel x0, x1, x2, eq" => |a| a.csel(W64, X0, X1, X2, Cond::Eq);
        "csinc w0, w1, w2, ne" => |a| a.csinc(W32, X0, X1, X2, Cond::Ne);
        "csinv x0, x1, x2, lt" => |a| a.csinv(W64, X0, X1, X2, Cond::Lt);
        "ccmp x0, x1, #0x0, eq" => |a| a.ccmp(W64, X0, X1, 0, Cond::Eq);
        "ccmp w3, w4, #0x2, lo" => |a| a.ccmp(W32, X3, X4, 2, Cond::Lo);
        "cset w0, lt" => |a| a.cset(W32, X0, Cond::Lt);
    });
    let conditions = [
        (Cond::Eq, "eq"),
        (Cond::Ne, "ne"),
        (Cond::Hs, "hs"),
        (Cond::Lo, "lo"),
        (Cond::Mi, "mi"),
        (Cond::Pl, "pl"),
        (Cond::Vs, "vs"),
        (Cond::Vc, "vc"),
        (Cond::Hi, "hi"),
        (Cond::Ls, "ls"),
        (Cond::Ge, "ge"),
        (Cond::Lt, "lt"),
        (Cond::Gt, "gt"),
        (Cond::Le, "le"),
    ];
    for (cond, name) in conditions {
        let code = bytes(|a| {
            let label = a.new_label();
            a.bind(label);
            a.b_cond(cond, label);
            a.cset(W64, X3, cond);
        });
        assert_eq!(
            disassembler::aarch64(&code),
            [format!("b.{name} 0x0"), format!("cset x3, {name}")]
        );
        assert_eq!(cond.invert().invert(), cond);
        assert_ne!(cond.invert(), cond);
    }
}

#[test]
fn loads_and_stores() {
    let register = |base, index, extend, shifted| MemOperand::Register {
        base,
        index,
        extend,
        shifted,
    };
    assert_encodings!(Assembler, disassembler::aarch64, {
        "ldr x0, [x1, #0x8]" => |a| a.ldr(W64, X0, MemOperand::Offset(X1, 8));
        "ldr x0, [x1]" => |a| a.ldr(W64, X0, MemOperand::Offset(X1, 0));
        "ldr x0, [x1, #0x7ff8]" => |a| a.ldr(W64, X0, MemOperand::Offset(X1, 32760));
        "ldur x0, [sp, #-0x8]" => |a| a.ldr(W64, X0, MemOperand::Offset(SP, -8));
        "ldur x0, [x1, #0x4]" => |a| a.ldr(W64, X0, MemOperand::Offset(X1, 4));
        "ldur x0, [x1, #0xff]" => |a| a.ldr(W64, X0, MemOperand::Offset(X1, 255));
        "ldur x0, [x1, #-0x100]" => |a| a.ldr(W64, X0, MemOperand::Offset(X1, -256));
        "ldr w0, [x1, #0x3ffc]" => |a| a.ldr(W32, X0, MemOperand::Offset(X1, 16380));
        "str xzr, [sp, #0x10]" => |a| a.str(W64, XZR, MemOperand::Offset(SP, 16));
        "str w3, [x28, #0x4]" => |a| a.str(W32, X3, MemOperand::Offset(X28, 4));
        "ldrb w0, [x1, #0xfff]" => |a| a.load_store(MemOp::Ldrb, 0, MemOperand::Offset(X1, 4095));
        "ldrh w0, [x1, #0x2]" => |a| a.load_store(MemOp::Ldrh, 0, MemOperand::Offset(X1, 2));
        "ldurh w0, [x1, #0x1]" => |a| a.load_store(MemOp::Ldrh, 0, MemOperand::Offset(X1, 1));
        "ldursb x0, [x1, #-0x1]" => |a| a.load_store(MemOp::LdrsbX, 0, MemOperand::Offset(X1, -1));
        "ldrsb w0, [x1]" => |a| a.load_store(MemOp::LdrsbW, 0, MemOperand::Offset(X1, 0));
        "ldrsh x0, [x1, #0x2]" => |a| a.load_store(MemOp::LdrshX, 0, MemOperand::Offset(X1, 2));
        "ldrsh w0, [x1, #0x2]" => |a| a.load_store(MemOp::LdrshW, 0, MemOperand::Offset(X1, 2));
        "ldrsw x0, [x1, #0x4]" => |a| a.load_store(MemOp::Ldrsw, 0, MemOperand::Offset(X1, 4));
        "strb w0, [x1, #0x1]" => |a| a.load_store(MemOp::Strb, 0, MemOperand::Offset(X1, 1));
        "sturh w0, [x1, #-0x2]" => |a| a.load_store(MemOp::Strh, 0, MemOperand::Offset(X1, -2));
        "ldr d0, [x1, #0x8]" => |a| a.ldr_d(D0, MemOperand::Offset(X1, 8));
        "str d31, [sp]" => |a| a.str_d(D31, MemOperand::Offset(SP, 0));
        "stur d8, [x29, #-0x8]" => |a| a.str_d(D8, MemOperand::Offset(X29, -8));
        "ldr x0, [x1, x2, lsl #0x3]" => |a| a.ldr(W64, X0, register(X1, X2, Extend::Uxtx, true));
        "ldr x0, [sp, x16]" => |a| a.ldr(W64, X0, register(SP, X16, Extend::Uxtx, false));
        "ldr w0, [x1, w2, sxtw #0x2]" => |a| a.ldr(W32, X0, register(X1, X2, Extend::Sxtw, true));
        "ldrb w0, [x1, w2, uxtw]" => |a| a.load_store(MemOp::Ldrb, 0, register(X1, X2, Extend::Uxtw, false));
        "strh w0, [x1, x2, lsl #0x1]" => |a| a.load_store(MemOp::Strh, 0, register(X1, X2, Extend::Uxtx, true));
        "str d1, [x1, x2, lsl #0x3]" => |a| a.str_d(D1, register(X1, X2, Extend::Uxtx, true));
        "str x0, [sp, #-0x10]!" => |a| a.str(W64, X0, MemOperand::PreIndex(SP, -16));
        "ldr x0, [sp], #0x10" => |a| a.ldr(W64, X0, MemOperand::PostIndex(SP, 16));
        "str d8, [sp, #-0x10]!" => |a| a.str_d(D8, MemOperand::PreIndex(SP, -16));
        "ldr d8, [sp], #0x10" => |a| a.ldr_d(D8, MemOperand::PostIndex(SP, 16));
        "ldr s0, [x1, #0x4]" => |a| a.load_store(MemOp::LdrS, 0, MemOperand::Offset(X1, 4));
        "str s31, [x1, x2, lsl #0x2]" => |a| a.load_store(MemOp::StrS, 31, register(X1, X2, Extend::Uxtx, true));
        "str q0, [x1, #0x10]" => |a| a.load_store(MemOp::StrQ, 0, MemOperand::Offset(X1, 16));
        "stur q31, [x1, #0x8]" => |a| a.load_store(MemOp::StrQ, 31, MemOperand::Offset(X1, 8));
        "ldr q2, [x3, #0xfff0]" => |a| a.load_store(MemOp::LdrQ, 2, MemOperand::Offset(X3, 0xfff0));
        "stp x29, x30, [sp, #-0x10]!" => |a| a.stp(FP, LR, PairOperand::PreIndex(SP, -16));
        "ldp x29, x30, [sp], #0x10" => |a| a.ldp(FP, LR, PairOperand::PostIndex(SP, 16));
        "stp x19, x20, [sp, #0x10]" => |a| a.stp(X19, X20, PairOperand::Offset(SP, 16));
        "ldp x0, x1, [x2, #-0x200]" => |a| a.ldp(X0, X1, PairOperand::Offset(X2, -512));
        "stp d8, d9, [sp, #-0x10]!" => |a| a.stp_d(D8, D9, PairOperand::PreIndex(SP, -16));
        "ldp d8, d9, [sp, #0x1f8]" => |a| a.ldp_d(D8, D9, PairOperand::Offset(SP, 504));
    });
}

/// Emits two accesses of `load_store_pairing()`, with `between` between them.
fn access_twice(
    a: &mut Assembler,
    (op, rt, base, offset): (MemOp, u8, Gpr, i32),
    between: impl FnOnce(&mut Assembler),
    (op2, rt2, base2, offset2): (MemOp, u8, Gpr, i32),
) {
    a.load_store_pairing(op, rt, MemOperand::Offset(base, offset));
    between(a);
    a.load_store_pairing(op2, rt2, MemOperand::Offset(base2, offset2));
}

#[test]
fn neighboring_accesses_become_pairs() {
    use MemOp::*;
    let twice = |a: &mut Assembler, first, second| access_twice(a, first, |_| {}, second);
    assert_encodings!(Assembler, disassembler::aarch64, {
        "stp x1, x2, [x0, #0x8]" => |a| twice(&mut a, (StrX, 1, X0, 8), (StrX, 2, X0, 16));
        "stp x2, x1, [x0, #0x8]" => |a| twice(&mut a, (StrX, 1, X0, 16), (StrX, 2, X0, 8));
        "stp x1, x1, [x0]" => |a| twice(&mut a, (StrX, 1, X0, 0), (StrX, 1, X0, 8));
        "stp x0, xzr, [x0]" => |a| twice(&mut a, (StrX, 0, X0, 0), (StrX, 31, X0, 8));
        "stp w1, w2, [x0, #0x4]" => |a| twice(&mut a, (StrW, 1, X0, 4), (StrW, 2, X0, 8));
        "stp d1, d2, [sp, #0x8]" => |a| twice(&mut a, (StrD, 1, SP, 8), (StrD, 2, SP, 16));
        "ldp x1, x2, [x0, #0x8]" => |a| twice(&mut a, (LdrX, 1, X0, 8), (LdrX, 2, X0, 16));
        "ldp x2, x1, [x0, #0x8]" => |a| twice(&mut a, (LdrX, 1, X0, 16), (LdrX, 2, X0, 8));
        // The last load may replace the base.
        "ldp x1, x0, [x0, #0x8]" => |a| twice(&mut a, (LdrX, 1, X0, 8), (LdrX, 0, X0, 16));
        "ldp w1, w2, [x0, #0x4]" => |a| twice(&mut a, (LdrW, 1, X0, 4), (LdrW, 2, X0, 8));
        // A double is no base, whatever its number.
        "ldp d0, d1, [x0]" => |a| twice(&mut a, (LdrD, 0, X0, 0), (LdrD, 1, X0, 8));
        "stp x1, x2, [x0, #0x1f8]" => |a| twice(&mut a, (StrX, 1, X0, 504), (StrX, 2, X0, 512));
        "stp x1, x2, [x0, #-0x100]" => |a| twice(&mut a, (StrX, 1, X0, -256), (StrX, 2, X0, -248));
        // The third access starts a pair of its own.
        "stp x1, x2, [x0]; stp x3, x4, [x0, #0x10]" => |a| {
            twice(&mut a, (StrX, 1, X0, 0), (StrX, 2, X0, 8));
            twice(&mut a, (StrX, 3, X0, 16), (StrX, 4, X0, 24));
        };
    });
}

#[test]
fn accesses_that_must_not_become_pairs() {
    use MemOp::*;
    let twice = |a: &mut Assembler, first, second| access_twice(a, first, |_| {}, second);
    assert_encodings!(Assembler, disassembler::aarch64, {
        // The second load uses what the first one loaded.
        "ldr x0, [x0, #0x8]; ldr x2, [x0, #0x10]" => |a| twice(&mut a, (LdrX, 0, X0, 8), (LdrX, 2, X0, 16));
        "ldr w0, [x0, #0x4]; ldr w2, [x0, #0x8]" => |a| twice(&mut a, (LdrW, 0, X0, 4), (LdrW, 2, X0, 8));
        // Both load into one register.
        "ldr x1, [x0, #0x8]; ldr x1, [x0, #0x10]" => |a| twice(&mut a, (LdrX, 1, X0, 8), (LdrX, 1, X0, 16));
        "ldr d1, [x0, #0x8]; ldr d1, [x0, #0x10]" => |a| twice(&mut a, (LdrD, 1, X0, 8), (LdrD, 1, X0, 16));
        // Different bases, distances, sizes, register classes and directions.
        "str x1, [x0, #0x8]; str x2, [x3, #0x10]" => |a| twice(&mut a, (StrX, 1, X0, 8), (StrX, 2, X3, 16));
        "str x1, [x0, #0x8]; str x2, [x0, #0x18]" => |a| twice(&mut a, (StrX, 1, X0, 8), (StrX, 2, X0, 24));
        "str x1, [x0, #0x8]; str x2, [x0, #0x8]" => |a| twice(&mut a, (StrX, 1, X0, 8), (StrX, 2, X0, 8));
        "str x1, [x0, #0x8]; str w2, [x0, #0x10]" => |a| twice(&mut a, (StrX, 1, X0, 8), (StrW, 2, X0, 16));
        "str x1, [x0, #0x8]; str d2, [x0, #0x10]" => |a| twice(&mut a, (StrX, 1, X0, 8), (StrD, 2, X0, 16));
        "str x1, [x0, #0x8]; ldr x2, [x0, #0x10]" => |a| twice(&mut a, (StrX, 1, X0, 8), (LdrX, 2, X0, 16));
        "strh w1, [x0]; strh w2, [x0, #0x2]" => |a| twice(&mut a, (Strh, 1, X0, 0), (Strh, 2, X0, 2));
        // Offsets that pairs do not have.
        "str x1, [x0, #0x200]; str x2, [x0, #0x208]" => |a| twice(&mut a, (StrX, 1, X0, 512), (StrX, 2, X0, 520));
        "stur x1, [x0, #0x4]; stur x2, [x0, #0xc]" => |a| twice(&mut a, (StrX, 1, X0, 4), (StrX, 2, X0, 12));
        // Something comes between them.
        "str x1, [x0]; nop; str x2, [x0, #0x8]" => |a| access_twice(&mut a, (StrX, 1, X0, 0), |a| a.nop(), (StrX, 2, X0, 8));
        "str x1, [x0]; str x2, [x0, #0x8]" => |a| {
            let between = |a: &mut Assembler| {
                let label = a.new_label();
                a.bind(label);
            };
            access_twice(&mut a, (StrX, 1, X0, 0), between, (StrX, 2, X0, 8));
        };
        "str x1, [x0]; str x2, [x0, #0x8]" => |a| {
            let between = |a: &mut Assembler| assert_eq!(a.offset(), 4);
            access_twice(&mut a, (StrX, 1, X0, 0), between, (StrX, 2, X0, 8));
        };
        // Other users of the assembler get what they ask for.
        "str x1, [x0]; str x2, [x0, #0x8]" => |a| {
            a.str(W64, X1, MemOperand::Offset(X0, 0));
            a.str(W64, X2, MemOperand::Offset(X0, 8));
        };
    });
}

#[test]
#[should_panic(expected = "not encodable")]
fn unencodable_load_offset_is_rejected() {
    bytes(|a| a.ldr(W64, X0, MemOperand::Offset(X1, 32768)));
}

#[test]
fn branches_and_misc() {
    assert_encodings!(Assembler, disassembler::aarch64, {
        "b 0x4" => |a| {
            let label = a.new_label();
            a.b(label);
            a.bind(label);
        };
        "bl 0x4" => |a| {
            let label = a.new_label();
            a.bl(label);
            a.bind(label);
        };
        "nop; b.eq 0x0" => |a| {
            let label = a.new_label();
            a.bind(label);
            a.nop();
            a.b_cond(Cond::Eq, label);
        };
        "cbz x3, 0x0" => |a| {
            let label = a.new_label();
            a.bind(label);
            a.cbz(W64, X3, label);
        };
        "cbnz w3, 0x8; nop" => |a| {
            let label = a.new_label();
            a.cbnz(W32, X3, label);
            a.nop();
            a.bind(label);
        };
        "tbz x3, #0x28, 0x4" => |a| {
            let label = a.new_label();
            a.tbz(X3, 40, label);
            a.bind(label);
        };
        "tbnz w3, #0x3, 0x0" => |a| {
            let label = a.new_label();
            a.bind(label);
            a.tbnz(X3, 3, label);
        };
        "adr x0, 0x4" => |a| {
            let label = a.new_label();
            a.adr(X0, label);
            a.bind(label);
        };
        "nop; adr x5, 0x0" => |a| {
            let label = a.new_label();
            a.bind(label);
            a.nop();
            a.adr(X5, label);
        };
        "br x16" => |a| a.br(X16);
        "blr x17" => |a| a.blr(X17);
        "ret" => |a| a.ret();
        "nop" => |a| a.nop();
        "brk #0x0" => |a| a.brk(0);
        "brk #0xf000" => |a| a.brk(0xf000);
        "udf #0x0" => |a| a.udf(0);
    });
}

#[test]
fn scalar_doubles() {
    assert_encodings!(Assembler, disassembler::aarch64, {
        "fmov d0, d1" => |a| a.float_unary(FloatUnary::Mov, FloatSize::Double, D0, D1);
        "fmov d0, x1" => |a| a.gpr_to_float(FloatSize::Double, D0, X1);
        "fmov d0, xzr" => |a| a.gpr_to_float(FloatSize::Double, D0, XZR);
        "fmov s0, w1" => |a| a.gpr_to_float(FloatSize::Single, D0, X1);
        "fmov s31, w30" => |a| a.gpr_to_float(FloatSize::Single, D31, X30);
        "fmov w0, s1" => |a| a.float_to_gpr(FloatSize::Single, X0, D1);
        "fmov w30, s31" => |a| a.float_to_gpr(FloatSize::Single, X30, D31);
        "fmov x0, d1" => |a| a.float_to_gpr(FloatSize::Double, X0, D1);
        "fmov d0, #1.5" => |a| a.fmov_imm(D0, 1.5);
        "fmov d1, #-2.0" => |a| a.fmov_imm(D1, -2.0);
        "fmov d2, #0.125" => |a| a.fmov_imm(D2, 0.125);
        "fmov d3, #31.0" => |a| a.fmov_imm(D3, 31.0);
        "fadd d0, d1, d2" => |a| a.float_binary(FloatBinary::Add, FloatSize::Double, D0, D1, D2);
        "fsub d3, d4, d5" => |a| a.float_binary(FloatBinary::Sub, FloatSize::Double, D3, D4, D5);
        "fmul d29, d30, d31" => |a| a.float_binary(FloatBinary::Mul, FloatSize::Double, D29, D30, D31);
        "fdiv d16, d17, d8" => |a| a.float_binary(FloatBinary::Div, FloatSize::Double, D16, D17, D8);
        "fmin d0, d1, d2" => |a| a.float_binary(FloatBinary::Min, FloatSize::Double, D0, D1, D2);
        "fmax d29, d30, d31" => |a| a.float_binary(FloatBinary::Max, FloatSize::Double, D29, D30, D31);
        "fsqrt d0, d1" => |a| a.float_unary(FloatUnary::Sqrt, FloatSize::Double, D0, D1);
        "frintm d0, d1" => |a| a.float_unary(FloatUnary::RoundDown, FloatSize::Double, D0, D1);
        "frintp d30, d2" => |a| a.float_unary(FloatUnary::RoundUp, FloatSize::Double, D30, D2);
        "fneg d0, d1" => |a| a.float_unary(FloatUnary::Neg, FloatSize::Double, D0, D1);
        "fabs d0, d1" => |a| a.float_unary(FloatUnary::Abs, FloatSize::Double, D0, D1);
        "fcmp d0, d1" => |a| a.float_compare(FloatSize::Double, D0, D1);
        "scvtf d0, w1" => |a| a.convert_to_float(true, W32, FloatSize::Double, D0, X1);
        "scvtf d0, x1" => |a| a.convert_to_float(true, W64, FloatSize::Double, D0, X1);
        "fcvtzs w0, d1" => |a| a.convert_to_integer(true, W32, FloatSize::Double, X0, D1);
        "fcvtzs x0, d1" => |a| a.convert_to_integer(true, W64, FloatSize::Double, X0, D1);
        "fjcvtzs w0, d1" => |a| a.fjcvtzs(X0, D1);
        "fcvt d0, s1" => |a| a.float_convert(FloatSize::Single, D0, D1);
        "fcvt s31, d8" => |a| a.float_convert(FloatSize::Double, D31, D8);
    });
}

#[test]
fn fp_immediates_round_trip() {
    for imm8 in 0..=255u8 {
        // VFPExpandImm for a double.
        let sign = u64::from(imm8 >> 7);
        let b = u64::from((imm8 >> 6) & 1);
        let exponent = ((b ^ 1) << 10) | (if b == 1 { 0xff << 2 } else { 0 }) | u64::from((imm8 >> 4) & 3);
        let fraction = u64::from(imm8 & 0xf) << 48;
        let value = f64::from_bits((sign << 63) | (exponent << 52) | fraction);
        assert_eq!(encode_fp_immediate(value), Some(imm8), "{value}");
    }
    for value in [0.0, -0.0, 0.1, 32.0, 1.0 / 3.0, f64::NAN, f64::INFINITY, 0.0625] {
        assert_eq!(encode_fp_immediate(value), None, "{value}");
    }
}

#[test]
fn backward_branches_out_of_range_use_a_long_branch() {
    // TBZ reaches exactly 32 KiB back.
    let code = bytes(|a| {
        let label = a.new_label();
        a.bind(label);
        for _ in 0..8192 {
            a.nop();
        }
        a.tbz(X3, 3, label);
        a.tbnz(X4, 5, label);
        a.cbz(W64, X5, label);
    });
    assert_eq!(
        disassembler::aarch64_range(&code, 0x8000, code.len()),
        ["tbz w3, #0x3, 0x0", "tbz w4, #0x5, 0x800c", "b 0x0", "cbz x5, 0x0"]
    );

    // B.cond reaches exactly 1 MiB back.
    let code = bytes(|a| {
        let label = a.new_label();
        a.bind(label);
        for _ in 0..(1 << 18) {
            a.nop();
        }
        a.b_cond(Cond::Eq, label);
        a.b_cond(Cond::Lt, label);
        a.cbnz(W32, X0, label);
    });
    assert_eq!(
        disassembler::aarch64_range(&code, 0x10_0000, code.len()),
        ["b.eq 0x0", "b.ge 0x10000c", "b 0x0", "cbz w0, 0x100014", "b 0x0"]
    );
}

/// Follows the branch at `offset` and returns its target.
fn branch_target(code: &[u8], offset: usize) -> usize {
    let word = word_at(code, offset);
    let displacement = if word & 0xfc00_0000 == 0x1400_0000 {
        ((word << 6) as i32 >> 6) * 4
    } else if word & 0x7e00_0000 == 0x3600_0000 {
        ((word << 13) as i32 >> 18) * 4
    } else {
        ((word << 8) as i32 >> 13) * 4
    };
    (offset as i64 + i64::from(displacement)) as usize
}

#[test]
fn forward_branches_get_veneers_before_going_out_of_range() {
    let (mut code, work) = (crate::asm::test_code(), crate::asm::test_work());
    let mut assembler = Assembler::new(&mut code, &work);
    let far = assembler.new_label();
    let near = assembler.new_label();
    assembler.tbz(X3, 3, far);
    assembler.cbz(W64, X4, far);
    assembler.tbnz(X5, 63, near);
    for _ in 0..8 {
        assembler.nop();
    }
    assembler.bind(near);
    let nop_count = 9000;
    for _ in 0..nop_count {
        assembler.nop();
    }
    assembler.bind(far);
    assembler.ret();
    let far_offset = assembler.label_offset(far).unwrap();
    let code = assembler.finish().unwrap();

    // The near branch was resolved directly.
    assert_eq!(branch_target(&code, 8), 8 + 4 * 9);
    // The TBZ goes through a veneer; the CBZ still reaches directly.
    let veneer = branch_target(&code, 0);
    assert!(veneer < 32 * 1024);
    assert_eq!(word_at(&code, veneer) & 0xfc00_0000, 0x1400_0000);
    assert_eq!(branch_target(&code, veneer), far_offset);
    assert_eq!(branch_target(&code, 4), far_offset);
    // The fallthrough path jumps over the pool.
    let pool_start = veneer - 4;
    assert_eq!(branch_target(&code, pool_start), veneer + 4);
    // Everything else is the nops and the ret.
    let nops = code
        .chunks(4)
        .filter(|word| u32::from_le_bytes((*word).try_into().unwrap()) == NOP)
        .count();
    assert_eq!(nops, nop_count + 8);
    assert_eq!(code.len(), 4 * (3 + 8 + nop_count + 2 + 1));
}

#[test]
fn veneer_pools_do_not_split_a_label_reference_from_its_fixup() {
    // Sweep the distance so that some pool is due exactly before the
    // reference, which is the last instruction before its label.
    let references: [fn(&mut Assembler, Label); 2] = [|a, label| a.b(label), |a, label| a.ldr_literal(X1, label)];
    for reference in references {
        for nop_count in 8100..8192 {
            let (mut code, work) = (crate::asm::test_code(), crate::asm::test_work());
            let mut assembler = Assembler::new(&mut code, &work);
            let label = assembler.new_label();
            assembler.tbz(X3, 3, label);
            for _ in 0..nop_count {
                assembler.nop();
            }
            reference(&mut assembler, label);
            assembler.bind(label);
            assembler.ret();
            let code = assembler.finish().unwrap();
            assert_eq!(branch_target(&code, code.len() - 8), code.len() - 4, "{nop_count} nops");
        }
    }
}

#[test]
fn many_pending_branches_get_veneers() {
    let (mut code, work) = (crate::asm::test_code(), crate::asm::test_work());
    let mut assembler = Assembler::new(&mut code, &work);
    let labels: Vec<Label> = (0..300).map(|_| assembler.new_label()).collect();
    let mut branches = Vec::new();
    for (i, label) in labels.iter().enumerate() {
        branches.push((assembler.offset(), *label));
        assembler.tbz(Gpr((i % 29) as u8), (i % 64) as u8, *label);
        if i % 2 == 0 {
            assembler.b_cond(Cond::Ne, *label);
        }
    }
    for _ in 0..(40 * 1024 / 4) {
        assembler.nop();
    }
    for label in &labels {
        assembler.bind(*label);
        assembler.nop();
    }
    let offsets: Vec<usize> = labels
        .iter()
        .map(|label| assembler.label_offset(*label).unwrap())
        .collect();
    let code = assembler.finish().unwrap();
    for (i, (offset, _)) in branches.iter().enumerate() {
        let mut target = branch_target(&code, *offset);
        if target != offsets[i] {
            // A veneer.
            target = branch_target(&code, target);
        }
        assert_eq!(target, offsets[i], "branch {i}");
    }
}

#[test]
fn forward_branch_beyond_branch_range_fails() {
    let (mut code, work) = (crate::asm::test_code(), crate::asm::test_work());
    let mut assembler = Assembler::new(&mut code, &work);
    let label = assembler.new_label();
    assembler.adr(X0, label);
    for _ in 0..(1 << 18) {
        assembler.nop();
    }
    assembler.bind(label);
    assert_eq!(assembler.finish(), Err(AsmError::BranchOutOfRange));
}

#[test]
fn unbound_label_fails() {
    let (mut code, work) = (crate::asm::test_code(), crate::asm::test_work());
    let mut assembler = Assembler::new(&mut code, &work);
    let label = assembler.new_label();
    assembler.cbz(W64, X0, label);
    assert_eq!(assembler.finish(), Err(AsmError::UnboundLabel));
}

#[test]
fn alignment_and_data() {
    let code = bytes(|a| {
        a.ret();
        a.align_code(16);
        a.data_u32(0x1234_5678);
        a.data_bytes(&[1]);
        a.align_data(8);
        a.data_u64(u64::MAX);
    });
    assert_eq!(code.len(), 32);
    assert_eq!(word_at(&code, 4), NOP);
    assert_eq!(word_at(&code, 12), NOP);
    assert_eq!(word_at(&code, 16), 0x1234_5678);
    assert_eq!(code[20..24], [1, 0, 0, 0]);
    assert_eq!(code[24..], [0xff; 8]);
}

mod macro_assembler {
    use super::super::super::Address;
    use super::super::super::Condition;
    use super::super::super::DoubleCondition;
    use super::super::super::FprSet;
    use super::super::super::GprSet;
    use super::super::super::PortableMacroAssembler;
    use super::super::super::Scale;
    use super::super::macro_assembler::HAS_JSCVT;
    use super::*;
    use crate::asm::StoreAddress;

    fn base(register: Gpr, displacement: i32) -> Address {
        Address::new(register, displacement)
    }

    fn indexed(register: Gpr, index: Gpr, scale: Scale, displacement: i32) -> Address {
        Address::indexed(register, index, scale, displacement)
    }

    #[test]
    fn veneer_pools_do_not_split_the_moves_of_a_cell() {
        // NB: Sweep the distance so that some pool is due between the movz and the movk of the cell, which the cell
        //     place must cover both of.
        use crate::asm::relocation::RelocationKind;
        let cell = crate::asm::relocation::CellId::from_address(0x2_0000_1000).compressed();
        for nop_count in 8100..8192 {
            let (mut code, work) = (crate::asm::test_code(), crate::asm::test_work());
            let mut masm = MacroAssembler::new(&mut code, &work);
            let label = masm.new_label();
            masm.assembler.tbz(X3, 3, label);
            for _ in 0..nop_count {
                masm.assembler.nop();
            }
            masm.branch32_cell(Condition::Equal, X0, cell, label);
            masm.bind(label);
            let mut places = Vec::new();
            PortableMacroAssembler::finish(masm, &mut places).unwrap();
            let [(offset, RelocationKind::Aarch64CompressedMove)] = places[..] else {
                panic!("{places:?}");
            };
            let offset = offset as usize;
            // NB: A movz and a movk of the halfwords of w17, the value scratch register.
            let (movz, movk) = (word_at(&code, offset), word_at(&code, offset + 4));
            assert_eq!(movz & 0xffe0_001f, 0x5280_0011, "{nop_count} nops");
            assert_eq!(movk & 0xffe0_001f, 0x72a0_0011, "{nop_count} nops");
            assert_eq!(
                crate::asm::relocation::compressed_at(RelocationKind::Aarch64CompressedMove, &code[offset..]),
                cell.bits(),
                "{nop_count} nops"
            );
        }
    }

    #[test]
    fn jumps_through_tables() {
        for (first, subtraction) in [
            (-3, "add w17, w0, #0x3"),
            (5, "sub w17, w0, #0x5"),
            (i32::MIN, "mov w17, #-0x80000000; sub w17, w0, w17"),
        ] {
            let (mut code, work) = (crate::asm::test_code(), crate::asm::test_work());
            let mut masm = MacroAssembler::new(&mut code, &work);
            let [target, otherwise] = [masm.new_label(), masm.new_label()];
            masm.jump_through_table(X0, first, &[target, otherwise, target], otherwise);
            masm.bind(target);
            masm.assembler.nop();
            masm.bind(otherwise);
            masm.assembler.nop();
            let end = PortableMacroAssembler::finish(masm, &mut Vec::new()).unwrap();
            // NB: The code ends with the two targets, and the table comes right after it.
            let (otherwise, table) = (end - 4, end);
            let actual = disassembler::aarch64(&code[..end]).join("; ");
            let expected = format!(
                "{subtraction}; mov w16, #0x3; cmp w17, w16; b.hs {otherwise:#x}; adr x16, {table:#x}; \
                 ldr w17, [x16, w17, uxtw #0x2]; sub x16, x16, x17; br x16; nop; nop"
            );
            assert_eq!(actual, expected, "{first}");
            let entries = [0, 4, 8].map(|offset| word_at(&code, table + offset) as usize);
            assert_eq!(entries, [8, 4, 8], "{first}");
        }
    }

    #[test]
    fn addresses_are_legalized() {
        assert_encodings!(MacroAssembler, disassembler::aarch64, {
            "ldr x0, [x1, #0x8]" => |m| m.load64(X0, &base(X1, 8));
            "ldur x0, [x1, #-0x8]" => |m| m.load64(X0, &base(X1, -8));
            "mov x16, #0x10000; ldr x0, [x1, x16]" => |m| m.load64(X0, &base(X1, 0x10000));
            "mov x16, #0x8000; ldr d0, [sp, x16]" => |m| m.load_double(D0, &base(SP, 32768));
            "ldr x0, [x1, x2, lsl #0x3]" => |m| m.load64(X0, &indexed(X1, X2, Scale::Eight, 0));
            "ldrb w0, [x1, x2]" => |m| m.load8(X0, &indexed(X1, X2, Scale::One, 0));
            "add x16, x1, x2, uxtx #0x3; ldr w0, [x16]" => |m| m.load32(X0, &indexed(X1, X2, Scale::Eight, 0));
            "mov x16, #0x10; add x16, sp, x16; ldr x0, [x16, x2, lsl #0x3]" => |m| m.load64(X0, &indexed(SP, X2, Scale::Eight, 16));
            "mov x16, #0x3; add x16, x1, x16, uxtx; add x16, x16, x2, uxtx #0x2; ldrb w0, [x16]" => |m| m.load8(X0, &indexed(X1, X2, Scale::Four, 3));
            // Whatever the form of the address, only the low 32 bits of the index count.
            "ldr x0, [x1, w2, uxtw #0x3]" => |m| { let a = m.address_with_index32(X1, X2, X3, Scale::Eight, 0); m.load64(X0, &a); };
            "ldrb w0, [x1, w2, uxtw]" => |m| { let a = m.address_with_index32(X1, X2, X3, Scale::One, 0); m.load8(X0, &a); };
            "add x16, x1, w2, uxtw #0x3; ldr w0, [x16]" => |m| { let a = m.address_with_index32(X1, X2, X3, Scale::Eight, 0); m.load32(X0, &a); };
            "mov x16, #0x10; add x16, x1, x16, uxtx; ldr x0, [x16, w2, uxtw #0x3]" => |m| { let a = m.address_with_index32(X1, X2, X3, Scale::Eight, 16); m.load64(X0, &a); };
            "mov x16, #0x3; add x16, x1, x16, uxtx; add x16, x16, w2, uxtw #0x2; ldrb w0, [x16]" => |m| { let a = m.address_with_index32(X1, X2, X3, Scale::Four, 3); m.load8(X0, &a); };
            "add x0, x1, w2, uxtw #0x3; add x0, x0, #0x18" => |m| { let a = m.address_with_index32(X1, X2, X3, Scale::Eight, 24); m.load_effective_address(X0, &a); };
            "ldrsh w3, [x4, #0x2]" => |m| m.load16_sign_extend(X3, &base(X4, 2));
            "str xzr, [sp, #0x8]" => |m| m.store_imm64(&crate::asm::StoreAddress::outside_heap(base(SP, 8)), 0);
            "mov w17, #0x5; str w17, [x0]" => |m| m.store_imm32(&crate::asm::StoreAddress::outside_heap(base(X0, 0)), 5);
            "mov w17, #0x41; strb w17, [x0, #0x3]" => |m| m.store_imm8(&crate::asm::StoreAddress::outside_heap(base(X0, 3)), 0x41);
            "strh wzr, [x0, #0x2]" => |m| m.store_imm16(&crate::asm::StoreAddress::outside_heap(base(X0, 2)), 0);
            "strh w5, [x6, #0x6]" => |m| m.store16(&crate::asm::StoreAddress::outside_heap(base(X6, 6)), X5);
            "add x0, sp, x1, lsl #0x3; add x0, x0, #0x18" => |m| m.load_effective_address(X0, &indexed(SP, X1, Scale::Eight, 24));
            "mov x0, sp" => |m| m.move64(X0, SP);
        });
    }

    #[test]
    fn operations_are_legalized() {
        assert_encodings!(MacroAssembler, disassembler::aarch64, {
            "sub x0, x1, #0x5" => |m| m.add64_imm(X0, X1, -5);
            "mov x17, #0x3456; movk x17, #0x12, lsl #0x10; add x0, x1, x17" => |m| m.add64_imm(X0, X1, 0x12_3456);
            "add sp, sp, #0x10, lsl #0xc" => |m| m.add64_imm(SP, SP, 0x10000);
            "mov x17, #0x3456; movk x17, #0x12, lsl #0x10; sub sp, sp, x17" => |m| m.sub64_imm(SP, SP, 0x12_3456);
            "and x0, x1, #0xff" => |m| m.and64_imm(X0, X1, 0xff);
            "mov x17, #0x1234; and x0, x1, x17" => |m| m.and64_imm(X0, X1, 0x1234);
            "and x0, x1, #0x7ffffffff; orr x0, x0, #0x7f0000000000" => |m| m.replace_high_bits64(X0, X1, 0x7_ffff_ffff, 0x7f00_0000_0000);
            "mov x0, x1" => |m| m.or64_imm(X0, X1, 0);
            "mov w0, w0" => |m| m.and32_imm(X0, X0, 0xffff_ffff);
            "mvn x0, x1" => |m| m.xor64_imm(X0, X1, u64::MAX);
            "eor x0, x1, #0x10000000000; movk x0, #0xfff9, lsl #0x30" => |m| m.xor64_imm_of_u48(X0, X1, 0xfff9_0100_0000_0000);
            "mov x0, x1; movk x0, #0xfff9, lsl #0x30" => |m| m.xor64_imm_of_u48(X0, X1, 0xfff9 << 48);
            "movk x0, #0xfff9, lsl #0x30" => |m| m.xor64_imm_of_u48(X0, X0, 0xfff9 << 48);
            // No logical instruction has these low bits as its immediate.
            "mov x17, #0x50000000000; movk x17, #0xfff9, lsl #0x30; eor x0, x1, x17" => |m| m.xor64_imm_of_u48(X0, X1, 0xfff9_0500_0000_0000);
            "add x17, x1, x2; str x17, [x0, #0x8]" => |m| m.store_sum64(&StoreAddress::outside_heap(Address::new(X0, 8)), X1, X2);
            "mov w0, w0" => |m| m.shl32_imm(X0, X0, 32);
            "asr w0, w1, #0x1" => |m| m.sar32_imm(X0, X1, 33);
            "cmp w1, #0x1, lsl #0xc; cset w0, hi" => |m| m.compare32_imm_set(Condition::Above, X0, X1, 4096);
            "cmp w0, w1; csel w2, w3, w4, lt" => |m| m.select32(Condition::LessThan, X0, X1, X2, X3, X4);
            "ldr x16, 0x8; blr x16" => |m| m.call_absolute(0x1234_5678_9abc);
            "frintz d0, d1" => |m| m.trunc_double(D0, D1);
            "clz w0, w1" => |m| m.count_leading_zeros32(X0, X1);
            "fcvt s0, d1; fcvt d0, s0" => |m| m.round_double_to_float(D0, D1);
            "rev w0, w1" => |m| m.byte_swap32(X0, X1);
            "rev w30, w30" => |m| m.byte_swap32(X30, X30);
            "mov w0, w1; movk x0, #0x7ffa, lsl #0x30" => |m| m.zero_extend32_with_high16(X0, X1, 0x7ffa);
            "rev x0, x1" => |m| m.byte_swap64(X0, X1);
            "rev x29, x2" => |m| m.byte_swap64(X29, X2);
            "fmov s0, w1; fcvt d0, s0" => |m| m.move_float_bits_to_double(D0, X1);
            "fcvt s31, d1; fmov w0, s31" => |m| m.move_double_as_float_bits(X0, D1);
            "fcvt h0, d1; fcvt d0, h0" => |m| m.round_double_to_half(D0, D1);
            "fmov d0, #1.0" => |m| m.move_double_imm(D0, 1.0);
            "fmov d0, xzr" => |m| m.move_double_imm(D0, 0.0);
            "ldr d0, 0x8" => |m| m.move_double_imm(D0, -0.0);
            "fcmp d0, d1; cset w0, mi; csinc w0, w0, wzr, le" => |m| m.compare_double_set(DoubleCondition::NotEqual, X0, D0, D1);
        });
    }

    #[test]
    fn branches() {
        macro_rules! backward {
            ($m:ident, $emit:expr) => {{
                let label = $m.new_label();
                $m.bind(label);
                $emit(&mut $m, label);
            }};
        }
        assert_encodings!(MacroAssembler, disassembler::aarch64, {
            "cbz w0, 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch32_imm(Condition::Equal, X0, 0, l));
            "mov w17, #0xfffa; cmp x17, x0, lsr #0x30; b.ne 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch_high16(Condition::NotEqual, X0, 0xfffa, X0, l));
            "asr x1, x0, #0x30; cmn w1, #0x7; b.eq 0x0; cmn w1, #0x6; b.ne 0x0" => |m| {
                backward!(m, |m: &mut MacroAssembler, l| {
                    m.extract_high16_for_compare(X1, X0);
                    m.branch_extracted_high16(Condition::Equal, X1, 0xfff9, l);
                    m.branch_extracted_high16(Condition::NotEqual, X1, 0xfffa, l);
                })
            };
            "mov w17, #0x7ffa0000; cmp x17, x0, lsr #0x20; b.eq 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch_high32(Condition::Equal, X0, 0x7ffa_0000, X0, l));
            "cmn x0, #0x1; b.lt 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch64_imm(Condition::LessThan, X0, -1, l));
            "eor x17, x0, #0x10000000000; cbz x17, 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch64_imm(Condition::Equal, X0, 1 << 40, l));
            "eor x17, x0, #0x100000000; cmp x17, #0x75; b.ne 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch64_imm(Condition::NotEqual, X0, (1 << 32) | 0x75, l));
            "mov x17, #0x7ffb000000000000; cmp x0, x17; b.eq 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch64_imm(Condition::Equal, X0, 0x7ffb << 48, l));
            "mov x17, #0x10000000000; cmp x0, x17; b.lt 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch64_imm(Condition::LessThan, X0, 1 << 40, l));
            "tbnz x0, #0x30, 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch_test64(Condition::NonZero, X0, 1 << 48, l));
            "tst x0, #0xffff000000000000; b.eq 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch_test64(Condition::Zero, X0, 0xffff_0000_0000_0000, l));
            "tbnz w0, #0x1f, 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch32_imm(Condition::LessThan, X0, 0, l));
            "tbz w0, #0x1f, 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch32_imm(Condition::GreaterThanOrEqual, X0, 0, l));
            "tbnz x0, #0x3f, 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch64_imm(Condition::LessThan, X0, 0, l));
            "tbz x0, #0x3f, 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch64_imm(Condition::GreaterThanOrEqual, X0, 0, l));
            // These also depend on the other bits, or on another bound.
            "cmp w0, #0x0; b.gt 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch32_imm(Condition::GreaterThan, X0, 0, l));
            "cmp w0, #0x0; b.le 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch32_imm(Condition::LessThanOrEqual, X0, 0, l));
            "cmp w0, #0x1; b.lt 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch32_imm(Condition::LessThan, X0, 1, l));
            "tbz w0, #0x1f, 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch_test32(Condition::PositiveOrZero, X0, 0xff00_0000, l));
            "tst w0, #0x7f000000; b.mi 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch_test32(Condition::Negative, X0, 0x7f00_0000, l));
            "tbnz w0, #0x1f, 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch_test32(Condition::Negative, X0, 0x8000_0000, l));
            "mov x17, #0x1234; tst x0, x17; b.eq 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch_test64(Condition::Zero, X0, 0x1234, l));
            "cbz w0, 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch_test32(Condition::Zero, X0, u32::MAX, l));
            "tst w0, w1; b.ne 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch_test32_register(Condition::NonZero, X0, X1, l));
            "cbnz x0, 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch_test64(Condition::NonZero, X0, u64::MAX, l));
            "ldrh w16, [x1]; cbz w16, 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch16_memory_imm(Condition::Equal, &base(X1, 0), 0, l));
            "ldrh w16, [x1]; tbnz w16, #0xf, 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch_test16_memory(Condition::NonZero, &base(X1, 0), 0x8000, l));
            "ldrb w16, [x1]; tbz w16, #0x2, 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch_test8_memory(Condition::Zero, &base(X1, 0), 4, l));
            "ldrb w16, [x1]; cbnz w16, 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch_test8_memory(Condition::NonZero, &base(X1, 0), 0xff, l));
            "ldrb w16, [x1]; cmp w16, #0x81; b.ne 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch8_memory_imm(Condition::NotEqual, &base(X1, 0), 0x81, l));
            "ldr w16, [x1]; cbnz w16, 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch32_memory_imm(Condition::NotEqual, &base(X1, 0), 0, l));
            "ldr x16, [x1, #0x8]; cbz x16, 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch64_memory_imm(Condition::Equal, &base(X1, 8), 0, l));
            "ldr x16, [x1, #0x8]; cmp x16, #0x7; b.ne 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch64_memory_imm(Condition::NotEqual, &base(X1, 8), 7, l));
            "ldr w16, [x1]; cmn w16, #0x2; b.ge 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch32_memory_imm(Condition::GreaterThanOrEqual, &base(X1, 0), -2, l));
            "smull x17, w1, w2; cmp x17, w17, sxtw; b.ne 0x0; mov w0, w17" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch_mul32_overflow(X0, X1, X2, l));
            "lsl w0, w1, #0x2; cmp w1, w0, asr #0x2; b.ne 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch_mul32_imm_overflow(X0, X1, 4, l));
            "lsl w17, w0, #0x1e; cmp w0, w17, asr #0x1e; b.ne 0x0; mov w0, w17" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch_mul32_imm_overflow(X0, X0, 1 << 30, l));
            // The sign bit alone is a power of two, but a negative factor.
            "mov w16, #-0x80000000; smull x17, w1, w16; cmp x17, w17, sxtw; b.ne 0x0; mov w0, w17" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch_mul32_imm_overflow(X0, X1, i32::MIN, l));
            "mov w16, #0x3; smull x17, w1, w16; cmp x17, w17, sxtw; b.ne 0x0; mov w0, w17" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch_mul32_imm_overflow(X0, X1, 3, l));
            "subs w0, w0, #0x1; b.vs 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch_add32_imm_overflow(X0, X0, -1, l));
            "ldr x17, [x1, #0x8]; cmp sp, x17; b.lo 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch_if_stack_pointer_below(&base(X1, 8), l));
            "fcmp d0, d1; b.eq 0x0; b.vs 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch_double(DoubleCondition::EqualOrUnordered, D0, D1, l));
            "fcmp d0, d1; b.mi 0x0" => |m| backward!(m, |m: &mut MacroAssembler, l| m.branch_double(DoubleCondition::LessThan, D0, D1, l));
        });
    }

    #[test]
    fn conversions_of_doubles_to_int32() {
        fn exact_or_nan(m: &mut MacroAssembler) {
            let (nan, fail) = (m.new_label(), m.new_label());
            m.bind(nan);
            m.move64(X2, X3);
            m.bind(fail);
            m.branch_convert_double_to_int32_or_nan(X0, D1, fail, nan);
        }
        fn exact(m: &mut MacroAssembler) {
            let fail = m.new_label();
            m.bind(fail);
            m.branch_convert_double_to_int32(X0, D1, fail);
        }
        fn modular(m: &mut MacroAssembler) {
            let large = m.new_label();
            m.bind(large);
            assert_eq!(m.branch_double_to_int32_modular(X0, D1, large), !HAS_JSCVT);
        }
        if HAS_JSCVT {
            assert_encodings!(MacroAssembler, disassembler::aarch64, {
                "mov x2, x3; fjcvtzs w0, d1; b.eq 0x18; fcmp d1, d1; b.vc 0x4; b 0x0" => |m| exact_or_nan(&mut m);
                "fjcvtzs w0, d1; b.ne 0x0" => |m| exact(&mut m);
                "fjcvtzs w0, d1" => |m| modular(&mut m);
            });
        } else {
            assert_encodings!(MacroAssembler, disassembler::aarch64, {
                "mov x2, x3; fcvtzs w0, d1; scvtf d31, w0; fcmp d31, d1; b.vs 0x0; b.ne 0x4; cbnz w0, 0x24; fmov x17, d1; tbnz x17, #0x3f, 0x4" => |m| exact_or_nan(&mut m);
                "fcvtzs w0, d1; scvtf d31, w0; fcmp d31, d1; b.ne 0x0; cbnz w0, 0x1c; fmov x17, d1; tbnz x17, #0x3f, 0x0" => |m| exact(&mut m);
                "fcvtzs x0, d1; cmp x0, #0x1; ccmn x0, #0x1, #0x1, vc; b.vs 0x0; mov w0, w0" => |m| modular(&mut m);
            });
        }
    }

    #[test]
    fn frames() {
        let frame = MacroAssembler::frame(GprSet::of(&[X19, X20, X21, FP, LR, SP]), FprSet::of(&[D8]), 20);
        assert_eq!(frame.saved_gprs, GprSet::of(&[X19, X20, X21]));
        assert_eq!(frame.locals_size, 32);
        assert_eq!(frame.caller_stack_offset, 96);
        assert_encodings!(MacroAssembler, disassembler::aarch64, {
            "stp x29, x30, [sp, #-0x10]!; mov x29, sp; stp x19, x20, [sp, #-0x10]!; str x21, [sp, #-0x10]!; str d8, [sp, #-0x10]!; sub sp, sp, #0x20; add sp, sp, #0x20; ldr d8, [sp], #0x10; ldr x21, [sp], #0x10; ldp x19, x20, [sp], #0x10; ldp x29, x30, [sp], #0x10" => |m| {
                m.emit_prologue(&frame);
                m.emit_epilogue(&frame);
            };
            "stp x29, x30, [sp, #-0x10]!; mov x29, sp; mov x17, #0x10; movk x17, #0x1, lsl #0x10; sub x17, sp, x17; sub sp, sp, #0x1, lsl #0xc; cmp sp, x17; b.ls 0x28; ldr wzr, [sp]; b 0x14; mov sp, x17; ldr wzr, [sp]; mov x17, #0x10; movk x17, #0x1, lsl #0x10; add sp, sp, x17; ldp x29, x30, [sp], #0x10" => |m| {
                let frame = MacroAssembler::frame(GprSet::EMPTY, FprSet::EMPTY, 0x10008);
                m.emit_prologue(&frame);
                m.emit_epilogue(&frame);
            };
            "ldr wzr, [sp]; sub sp, sp, #0x7f0" => |m| m.allocate_stack(0x7f0);
            "ldr wzr, [sp]; sub x17, sp, #0x800; mov sp, x17; ldr wzr, [sp]" => |m| m.allocate_stack(0x800);
            "ldr wzr, [sp]; mov x17, #0x2010; sub x17, sp, x17; sub sp, sp, #0x1, lsl #0xc; ldr wzr, [sp]; sub sp, sp, #0x1, lsl #0xc; ldr wzr, [sp]; mov sp, x17; ldr wzr, [sp]" => |m| m.allocate_stack(0x2010);
        });
    }

    #[test]
    fn register_sets_are_consistent() {
        type M = MacroAssembler<'static>;
        assert!(M::ALLOCATABLE_GPRS.intersection(M::SCRATCH_GPRS).is_empty());
        assert!(M::ALLOCATABLE_FPRS.intersection(M::SCRATCH_FPRS).is_empty());
        assert!(!M::ALLOCATABLE_GPRS.contains(M::STACK_POINTER));
        assert!(!M::ALLOCATABLE_GPRS.contains(M::FRAME_POINTER));
        assert!(!M::ALLOCATABLE_GPRS.contains(LR));
        assert!(!M::ALLOCATABLE_GPRS.contains(X18));
        assert!(M::CALLEE_SAVED_GPRS.intersection(M::CALLER_SAVED_GPRS).is_empty());
        assert!(M::CALLEE_SAVED_FPRS.intersection(M::CALLER_SAVED_FPRS).is_empty());
        assert!(M::SCRATCH_GPRS.difference(M::CALLER_SAVED_GPRS).is_empty());
        assert_eq!(M::ALLOCATABLE_GPRS.len(), 26);
        assert_eq!(M::ALLOCATABLE_FPRS.len(), 31);
        assert_eq!(
            M::CALLEE_SAVED_GPRS.iter().collect::<Vec<_>>(),
            (19..31).map(Gpr).collect::<Vec<_>>()
        );
    }
}

#[test]
fn jumps_passing_indices_are_calls_without_anything_between_them() {
    // NB: The branches before the tables need veneers, which must not end up in a table.
    const COUNT: usize = 600;
    const NOPS_AFTER_BRANCHES: usize = 7000;
    let (mut code, work) = (crate::asm::test_code(), crate::asm::test_work());
    let mut masm = MacroAssembler::new(&mut code, &work);
    let labels: Vec<_> = (0..COUNT).map(|_| masm.new_label()).collect();
    for label in &labels {
        masm.branch_test64(Condition::NonZero, X0, 1, *label);
    }
    for _ in 0..NOPS_AFTER_BRANCHES {
        masm.patchable_nop();
    }
    masm.ret();
    let target = masm.new_label();
    let mut offsets = Vec::new();
    masm.jumps_passing_indices(&labels, 0, target, &mut |masm, _| offsets.push(masm.offset()));
    masm.bind(target);
    masm.ret();
    masm.finish().unwrap();

    // The BLs of a table all go to the code after it.
    let call_target = |offset: usize| {
        let word = word_at(&code, offset);
        assert_eq!(word >> 26, 0b10_0101, "a BL at {offset:#x}");
        offset + 4 * (word & 0x3ff_ffff) as usize
    };
    for table in offsets.chunks(256) {
        let end = table[0] + 4 * table.len();
        for (position, offset) in table.iter().enumerate() {
            assert_eq!(*offset, table[0] + 4 * position);
            assert_eq!(call_target(*offset), end);
        }
    }
}
