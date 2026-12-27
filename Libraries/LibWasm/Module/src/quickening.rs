/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Quickening: the validator rewrites some instructions in the engine's own copy of a module's code into forms that
//! say what validation found out about them, so that the interpreter's handlers for the common forms need no checks.
//! These rules are a contract between the validator and everything that executes code: the interpreter and the JIT.
//!
//! A rewrite never changes the length of an instruction or moves any other one, so branch targets and side-table
//! entries stay valid. Quickened forms use bytes WebAssembly leaves unused:
//!
//! - The prefix 0xFF, followed by a one-byte sub-opcode, for instructions with an immediate byte to spare.
//! - Single-byte opcodes from 0xF4 to 0xFA, for instructions with none (0xF0 to 0xF3 are the runtime's entry and exit
//!   pseudo-instructions), and from 0xE0 to 0xEC for constants.
//!
//! The rules:
//!
//! 1. A core load or store (opcodes 0x28 to 0x3E) whose memory argument is not exactly a one-byte alignment followed by
//!    the offset, for memory 0 as a memory32, becomes an explicitly bounds-checked access. That is every access that
//!    cannot use the guard pages of memory 0, because it accesses another memory or memory 0 is a memory64, and also
//!    every access whose alignment is encoded in more than one byte or that names memory 0 with an explicit memory
//!    index, so that the plain handlers can rely on the layout `op align offset`:
//!
//!    `op align [memory] offset` becomes `0xFF sub [memory] offset 0x01*`, where sub is the original opcode, plus 0x40
//!    if a memory index follows. The memory index and offset keep their original encodings. The alignment, which only
//!    matters to validation, is dropped; if it took more than one byte, `nop` instructions (0x01) fill the bytes it
//!    leaves over, after the access.
//!
//!    A SIMD load or store (0xFD followed by sub-opcode 0x00 to 0x0B or 0x54 to 0x5D) with such a memory argument works
//!    the same way, with its own sub-opcode: 0x80 plus the position of its SIMD sub-opcode in `SIMD_ACCESSES`, plus 0x20 if a
//!    memory index follows. A lane index, if the instruction has one, comes after the offset, and `nop` instructions
//!    fill what the SIMD sub-opcode and alignment leave over.
//!
//! 2. An instruction whose operand or local type is v128, where the plain form assumes a single 8-byte slot, becomes
//!    its v128 form with the same immediates (see `V128_FORMS`).
//!
//! 3. An `i32.const` or `i64.const` whose immediate takes n > 1 bytes becomes a fixed-width form, so that executing it
//!    takes a load instead of a decoding loop: `I32_CONST_FIXED + n - 2` (n up to 5) or `I64_CONST_FIXED + n - 2` (n
//!    up to 10), followed by the value in n little-endian bytes, which hold it since a LEB128 integer of n bytes has
//!    at most 7n bits. The value is sign-extended from those 8n bits, except that an i32 of 5 bytes and an i64 of 9 or
//!    10 bytes keep their value in the first 4 or 8 bytes, followed by zeros. Since a function body ends with `end`,
//!    reading the byte after a 3-byte value stays inside the code.
//!
//! Executing code may assume these rules have been applied: plain loads and stores access memory 0, which is a
//! memory32 with guard pages, their alignment takes one byte and no memory index follows it, and the plain forms of
//! the instructions in rule 2 never see v128 values.

#[cfg(test)]
mod tests;

pub const QUICK_PREFIX: u8 = 0xff;

/// The sub-opcode bit that says a memory index follows.
pub const CHECKED_ACCESS_HAS_MEMORY_INDEX: u8 = 0x40;

/// The first sub-opcode of checked SIMD accesses, and the bit that says a memory index follows.
pub const CHECKED_SIMD_ACCESS: u8 = 0x80;
pub const CHECKED_SIMD_ACCESS_HAS_MEMORY_INDEX: u8 = 0x20;

/// The SIMD sub-opcodes of the loads and stores, in the order of their checked sub-opcodes.
pub const SIMD_ACCESSES: [u32; 22] = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a,
    0x5b, 0x5c, 0x5d,
];

/// Those of them that have a lane index.
const SIMD_LANE_ACCESSES: std::ops::RangeInclusive<u32> = 0x54..=0x5b;

const SIMD_PREFIX: u8 = 0xfd;

/// The fixed-width form of an `i32.const` with a 2-byte immediate; those for 3 to 5 bytes follow (rule 3).
pub const I32_CONST_FIXED: u8 = 0xe0;
/// The fixed-width form of an `i64.const` with a 2-byte immediate; those for 3 to 10 bytes follow (rule 3).
pub const I64_CONST_FIXED: u8 = 0xe4;
const LAST_I64_CONST_FIXED: u8 = 0xec;

/// The rewrite of rule 3 for a constant at `position` whose immediate of `length` bytes has the value `value`, or
/// None if the immediate takes one byte.
pub fn fixed_constant(position: usize, length: usize, value: i64, is_i64: bool) -> Option<Rewrite> {
    if length < 2 {
        return None;
    }
    let opcode = if is_i64 { I64_CONST_FIXED } else { I32_CONST_FIXED } + (length - 2) as u8;
    let mut bytes = vec![opcode];
    let stored = if is_i64 { length.min(8) } else { length.min(4) };
    bytes.extend_from_slice(&value.to_le_bytes()[..stored]);
    bytes.resize(1 + length, 0);
    Some(Rewrite {
        position: position as u32,
        bytes,
    })
}

pub const LOCAL_GET_V128: u8 = 0xf4;
pub const LOCAL_SET_V128: u8 = 0xf5;
pub const LOCAL_TEE_V128: u8 = 0xf6;
pub const GLOBAL_GET_V128: u8 = 0xf7;
pub const GLOBAL_SET_V128: u8 = 0xf8;
pub const DROP_V128: u8 = 0xf9;
pub const SELECT_V128: u8 = 0xfa;

/// Each plain opcode with a v128 form, and that form.
pub const V128_FORMS: [(u8, u8); 7] = [
    (crate::opcode::LOCAL_GET, LOCAL_GET_V128),
    (crate::opcode::LOCAL_SET, LOCAL_SET_V128),
    (crate::opcode::LOCAL_TEE, LOCAL_TEE_V128),
    (crate::opcode::GLOBAL_GET, GLOBAL_GET_V128),
    (crate::opcode::GLOBAL_SET, GLOBAL_SET_V128),
    (crate::opcode::DROP, DROP_V128),
    (crate::opcode::SELECT, SELECT_V128),
];

/// The v128 form of a plain opcode.
pub fn v128_form(opcode: u8) -> Option<u8> {
    V128_FORMS
        .iter()
        .find_map(|&(plain, quickened)| (plain == opcode).then_some(quickened))
}

/// Bytes to write over a module's code, starting at `position`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rewrite {
    pub position: u32,
    pub bytes: Vec<u8>,
}

/// The rewrite of rule 1, for the access whose opcode is at `position`, with the alignment, memory index (if any),
/// and offset immediates encoded in the given byte ranges of `code`.
pub fn checked_access(
    code: &[u8],
    position: usize,
    alignment: std::ops::Range<usize>,
    memory: Option<std::ops::Range<usize>>,
    offset: std::ops::Range<usize>,
) -> Rewrite {
    let opcode = code[position];
    let mut bytes = vec![
        QUICK_PREFIX,
        opcode
            | if memory.is_some() {
                CHECKED_ACCESS_HAS_MEMORY_INDEX
            } else {
                0
            },
    ];
    if let Some(memory) = memory {
        bytes.extend_from_slice(&code[memory]);
    }
    bytes.extend_from_slice(&code[offset]);
    bytes.extend(std::iter::repeat_n(crate::opcode::NOP, alignment.len() - 1));
    Rewrite {
        position: position as u32,
        bytes,
    }
}

/// The rewrite of rule 1 for the SIMD access whose prefix is at `position`, its sub-opcode `sub_opcode`, its
/// alignment, memory index, and offset immediates in the given ranges of `code`, and a lane index at `lane` if it has
/// one. `end` is where the instruction ends.
pub fn checked_simd_access(
    code: &[u8],
    position: usize,
    sub_opcode: u32,
    memory: Option<std::ops::Range<usize>>,
    offset: std::ops::Range<usize>,
    end: usize,
) -> Rewrite {
    let index = SIMD_ACCESSES
        .iter()
        .position(|&access| access == sub_opcode)
        .expect("only SIMD accesses are rewritten") as u8;
    let mut bytes = vec![
        QUICK_PREFIX,
        CHECKED_SIMD_ACCESS
            + index
            + if memory.is_some() {
                CHECKED_SIMD_ACCESS_HAS_MEMORY_INDEX
            } else {
                0
            },
    ];
    if let Some(memory) = memory {
        bytes.extend_from_slice(&code[memory]);
    }
    bytes.extend_from_slice(&code[offset.start..end]);
    let length = end - position;
    bytes.resize(length, crate::opcode::NOP);
    Rewrite {
        position: position as u32,
        bytes,
    }
}

/// Apply rewrites, in the order of their positions, to a module's code. What undoes them is returned.
pub fn apply(code: &mut [u8], rewrites: &[Rewrite]) -> UndoLog {
    let mut log = Vec::new();
    let mut previous_position = 0;
    for rewrite in rewrites {
        let start = rewrite.position as usize;
        write_leb(&mut log, start - previous_position);
        previous_position = start;
        if rewrite.bytes[0] == QUICK_PREFIX {
            log.extend_from_slice(&code[start..start + length_of_what_checked_access_drops(&code[start..])]);
        }
        code[start..start + rewrite.bytes.len()].copy_from_slice(&rewrite.bytes);
    }
    UndoLog(log.into_boxed_slice())
}

/// What it takes to tell the bytes a module was compiled from by its quickened code, which is far smaller than a copy
/// of them: the position of each rewrite, as a LEB128 distance from the one before. The quickened form says what the
/// plain form was, except for a checked access, whose dropped bytes follow the position.
#[derive(Debug, Default)]
pub struct UndoLog(Box<[u8]>);

impl UndoLog {
    pub fn size(&self) -> usize {
        self.0.len()
    }

    /// Hands the original form of the quickened `code` to `take_piece`, piece by piece, until that returns false.
    /// Answers whether it took all of them.
    pub(crate) fn original_pieces(&self, code: &[u8], mut take_piece: impl FnMut(&[u8]) -> bool) -> bool {
        let mut log = &self.0[..];
        let mut position = 0;
        let mut end_of_previous = 0;
        while !log.is_empty() {
            position += read_leb(&mut log);
            if !take_piece(&code[end_of_previous..position]) {
                return false;
            }
            let instruction = &code[position..];
            let quickened = instruction[0];
            let length = match quickened {
                QUICK_PREFIX => {
                    let (dropped, rest_of_log) = log.split_at(length_of_what_checked_access_drops(log));
                    log = rest_of_log;
                    let kept = &instruction[2..2 + length_of_what_checked_access_keeps(instruction)];
                    if !take_piece(dropped) || !take_piece(kept) {
                        return false;
                    }
                    dropped.len() + kept.len()
                }
                I32_CONST_FIXED..=LAST_I64_CONST_FIXED => {
                    let (constant, length) = original_constant(instruction);
                    if !take_piece(&constant[..length]) {
                        return false;
                    }
                    length
                }
                _ => {
                    let plain = V128_FORMS
                        .iter()
                        .find_map(|&(plain, v128_form)| (v128_form == quickened).then_some(plain))
                        .expect("a rewrite makes a quickened form");
                    if !take_piece(&[plain]) {
                        return false;
                    }
                    1
                }
            };
            end_of_previous = position + length;
        }
        take_piece(&code[end_of_previous..])
    }
}

fn write_leb(bytes: &mut Vec<u8>, mut value: usize) {
    while value >= 0x80 {
        bytes.push(value as u8 | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
}

fn read_leb(bytes: &mut &[u8]) -> usize {
    let (leb, rest) = bytes.split_at(length_of_leb(bytes));
    *bytes = rest;
    leb.iter()
        .rev()
        .fold(0, |value, byte| value << 7 | usize::from(byte & 0x7f))
}

fn length_of_leb(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .position(|byte| byte & 0x80 == 0)
        .expect("the module is valid")
        + 1
}

/// The length of what the rewrite of rule 1 drops of the access that `access` starts with: its opcode, or its prefix
/// and sub-opcode, and its alignment.
fn length_of_what_checked_access_drops(access: &[u8]) -> usize {
    let mut length = 1;
    if access[0] == SIMD_PREFIX {
        length += length_of_leb(&access[length..]);
    }
    length + length_of_leb(&access[length..])
}

/// The length of what the rewrite of rule 1 keeps of an access, after the two bytes that `quickened` starts with: its
/// memory index, offset and lane index.
fn length_of_what_checked_access_keeps(quickened: &[u8]) -> usize {
    let sub_opcode = quickened[1];
    let immediates = &quickened[2..];
    let is_simd = sub_opcode & CHECKED_SIMD_ACCESS != 0;
    let has_memory_index = if is_simd {
        sub_opcode & CHECKED_SIMD_ACCESS_HAS_MEMORY_INDEX != 0
    } else {
        sub_opcode & CHECKED_ACCESS_HAS_MEMORY_INDEX != 0
    };
    let mut length = 0;
    if has_memory_index {
        length += length_of_leb(immediates);
    }
    length += length_of_leb(&immediates[length..]);
    if is_simd {
        let index = sub_opcode & !(CHECKED_SIMD_ACCESS | CHECKED_SIMD_ACCESS_HAS_MEMORY_INDEX);
        length += usize::from(SIMD_LANE_ACCESSES.contains(&SIMD_ACCESSES[usize::from(index)]));
    }
    length
}

/// The plain form of the constant that rule 3 made `quickened`, and its length. A signed LEB128 integer of a given
/// length has one encoding, as the validator checks the bits its last byte has to spare.
fn original_constant(quickened: &[u8]) -> ([u8; 11], usize) {
    let (opcode, immediate_length, width) = if quickened[0] < I64_CONST_FIXED {
        (crate::opcode::I32_CONST, quickened[0] - I32_CONST_FIXED + 2, 4)
    } else {
        (crate::opcode::I64_CONST, quickened[0] - I64_CONST_FIXED + 2, 8)
    };
    let immediate_length = usize::from(immediate_length);
    let stored = &quickened[1..1 + immediate_length.min(width)];
    let mut value = [if stored[stored.len() - 1] & 0x80 != 0 { 0xff } else { 0 }; 8];
    value[..stored.len()].copy_from_slice(stored);
    let mut value = i64::from_le_bytes(value);
    let mut original = [0; 11];
    original[0] = opcode;
    for byte in &mut original[1..=immediate_length] {
        *byte = value as u8 | 0x80;
        value >>= 7;
    }
    original[immediate_length] &= 0x7f;
    (original, 1 + immediate_length)
}
