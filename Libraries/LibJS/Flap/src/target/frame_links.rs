/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Unwind information for an interpreter whose handlers move the frame pointer.
//!
//! Handlers may build frames of their own below the frame of the interpreter's entry point and point `fp` at them.
//! The entry point's frame is then no longer at a fixed offset from `fp`, which is where its unwind information would
//! otherwise say it is. A runtime with such frames says with the FRAME_SAVED_FP and FRAME_RETURN_IP layout constants
//! where each of them keeps its caller's frame pointer and the address it returns to, as offsets from its own frame
//! pointer. The frame that its first function is called from returns to address zero, and has the entry point's frame
//! pointer for its caller's. The entry point gives its own frame those two words as well, so the unwind information
//! finds the entry point's frame by following them from `fp`, whichever frame a handler has pointed it at.

use crate::ObjectFormat;
use crate::frontend::layout::KnownLayoutConstant;
use crate::target::ir::RuntimeConstants;

const DW_CFA_DEF_CFA_EXPRESSION: u8 = 0x0f;
const DW_OP_DEREF: u8 = 0x06;
const DW_OP_CONST1U: u8 = 0x08;
const DW_OP_CONSTS: u8 = 0x11;
const DW_OP_DUP: u8 = 0x12;
const DW_OP_DROP: u8 = 0x13;
const DW_OP_OVER: u8 = 0x14;
const DW_OP_SWAP: u8 = 0x16;
const DW_OP_MINUS: u8 = 0x1c;
const DW_OP_PLUS: u8 = 0x22;
const DW_OP_PLUS_UCONST: u8 = 0x23;
const DW_OP_SHR: u8 = 0x25;
const DW_OP_BRA: u8 = 0x28;
const DW_OP_SKIP: u8 = 0x2f;
const DW_OP_BREG0: u8 = 0x70;

/// What an operation that branches takes of an expression, with the offset it branches by.
const BRANCH_SIZE: usize = 3;

/// Where a frame keeps the two words that link it to its caller, as offsets from its frame pointer.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FrameLinks {
    pub(crate) saved_frame_pointer: i64,
    pub(crate) return_address: i64,
}

impl FrameLinks {
    pub(crate) fn of(runtime: &RuntimeConstants, object_format: ObjectFormat) -> Option<Self> {
        // The unwind codes of Windows have no way to follow the links, so the entry point's frame has none there.
        if object_format == ObjectFormat::Coff {
            return None;
        }
        let saved_frame_pointer = runtime.get(KnownLayoutConstant::FrameSavedFp)?;
        let return_address = runtime.get(KnownLayoutConstant::FrameReturnIp)?;
        assert!(
            saved_frame_pointer < 0 && return_address < 0,
            "the entry point's frame has its frame record at its frame pointer, so its links go below that"
        );
        Some(Self {
            saved_frame_pointer,
            return_address,
        })
    }

    /// How much of the stack below the frame pointer of the entry point's frame its links take. The stack stays
    /// aligned to 16 bytes.
    pub(crate) fn size(self) -> i64 {
        let lowest = self.saved_frame_pointer.min(self.return_address);
        (-lowest + 15) & !15
    }

    /// The directive that defines the canonical frame address of the entry point's frame, which is `offset` above
    /// that frame's frame pointer, by following the links from the DWARF register `frame_pointer`.
    pub(crate) fn canonical_frame_address(self, frame_pointer: u8, offset: u32) -> String {
        // The expression's stack holds the frame pointer of a frame, and a load puts a word of that frame above it.
        let load_caller = load_word_of_frame(self.saved_frame_pointer);
        let load_return_address = load_word_of_frame(self.return_address);
        // The sign of the difference between the frame pointers of a frame and its caller says which is above. An old
        // libgcc takes the operands of the operations that compare the wrong way around.
        let is_caller_above = [DW_OP_OVER, DW_OP_OVER, DW_OP_MINUS, DW_OP_CONST1U, 63, DW_OP_SHR];
        let move_to_caller = [DW_OP_SWAP, DW_OP_DROP];
        let stay_at_frame = [DW_OP_DROP];

        let check_caller_size = load_caller.len() + is_caller_above.len() + BRANCH_SIZE;
        let stay_at_frame_size = stay_at_frame.len() + BRANCH_SIZE;
        let check_return_address_size = load_return_address.len() + BRANCH_SIZE;
        let loop_size = check_caller_size + stay_at_frame_size + move_to_caller.len() + check_return_address_size;
        let move_to_entry_frame_size = load_caller.len() + move_to_caller.len();

        // The frame that the frame pointer points at.
        let mut expression = vec![DW_OP_BREG0 + frame_pointer, 0];

        // Move to the caller for as long as the frame returns somewhere.
        let to_return_address_check = loop_size - check_return_address_size;
        push_branch(&mut expression, DW_OP_SKIP, to_return_address_check as isize);
        expression.extend(&load_caller);
        expression.extend(is_caller_above);
        push_branch(&mut expression, DW_OP_BRA, stay_at_frame_size as isize);
        // Frames are below their callers, so links that say otherwise have been overwritten, and may go in circles.
        // The loop ends at the frame with such a link, which the expression takes for the entry point's frame. The
        // address is then wrong, but an unwinder reads nothing through that link to get it.
        let past_entry_frame = move_to_caller.len() + check_return_address_size + move_to_entry_frame_size;
        expression.extend(stay_at_frame);
        push_branch(&mut expression, DW_OP_SKIP, past_entry_frame as isize);
        expression.extend(move_to_caller);
        expression.extend(load_return_address);
        push_branch(&mut expression, DW_OP_BRA, -(loop_size as isize));

        // The frame that returns nowhere has the entry point's frame for its caller.
        expression.extend(load_caller);
        expression.extend(move_to_caller);

        expression.push(DW_OP_PLUS_UCONST);
        push_unsigned(&mut expression, u64::from(offset));

        let mut bytes = vec![DW_CFA_DEF_CFA_EXPRESSION];
        push_unsigned(&mut bytes, expression.len() as u64);
        bytes.extend(expression);
        let bytes: Vec<_> = bytes.iter().map(|byte| format!("{byte:#04x}")).collect();
        format!("    .cfi_escape {}", bytes.join(", "))
    }
}

/// The operations that push the word at `offset` from the frame pointer on top of an expression's stack.
fn load_word_of_frame(offset: i64) -> Vec<u8> {
    let mut operations = vec![DW_OP_DUP, DW_OP_CONSTS];
    push_signed(&mut operations, offset);
    operations.extend([DW_OP_PLUS, DW_OP_DEREF]);
    operations
}

/// An operation branches by a signed 16-bit offset from the operation after it.
fn push_branch(bytes: &mut Vec<u8>, operation: u8, offset: isize) {
    let offset = i16::try_from(offset).expect("an expression is far shorter than a branch reaches");
    bytes.push(operation);
    bytes.extend(offset.to_le_bytes());
}

fn push_unsigned(bytes: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            bytes.push(byte);
            return;
        }
        bytes.push(byte | 0x80);
    }
}

fn push_signed(bytes: &mut Vec<u8>, mut value: i64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        let sign_is_set = byte & 0x40 != 0;
        if (value == 0 && !sign_is_set) || (value == -1 && sign_is_set) {
            bytes.push(byte);
            return;
        }
        bytes.push(byte | 0x80);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn links(saved_frame_pointer: i64, return_address: i64) -> FrameLinks {
        let runtime = RuntimeConstants::from_values([
            (KnownLayoutConstant::FrameSavedFp, saved_frame_pointer),
            (KnownLayoutConstant::FrameReturnIp, return_address),
        ]);
        FrameLinks::of(&runtime, ObjectFormat::Elf).unwrap()
    }

    /// The operand of the operation before `position`, which every one in these expressions has in a single byte:
    /// seven bits, signed or not.
    fn operand(expression: &[u8], position: &mut usize, signed: bool) -> u64 {
        let byte = expression[*position];
        *position += 1;
        assert_eq!(byte & 0x80, 0);
        if signed {
            i64::from((byte << 1) as i8 >> 1) as u64
        } else {
            u64::from(byte)
        }
    }

    /// Runs the expression of a `.cfi_escape` directive that defines the canonical frame address, with `memory` as
    /// the words at the addresses it loads from.
    fn evaluate(directive: &str, frame_pointer: (u8, u64), memory: &[(u64, u64)]) -> u64 {
        let bytes: Vec<u8> = directive
            .trim_start()
            .strip_prefix(".cfi_escape ")
            .unwrap()
            .split(", ")
            .map(|byte| u8::from_str_radix(byte.strip_prefix("0x").unwrap(), 16).unwrap())
            .collect();
        assert_eq!(bytes[0], DW_CFA_DEF_CFA_EXPRESSION);
        let expression = &bytes[2..];
        assert_eq!(usize::from(bytes[1]), expression.len());

        let load = |address: u64| {
            let word = memory.iter().find(|(at, _)| *at == address);
            word.unwrap_or_else(|| panic!("load from {address:#x}")).1
        };
        let mut stack: Vec<u64> = Vec::new();
        let mut position = 0;
        let mut steps = 0;
        while position < expression.len() {
            steps += 1;
            assert!(steps < 1000, "the expression does not end");
            let operation = expression[position];
            position += 1;
            match operation {
                DW_OP_DEREF => {
                    let address = stack.pop().unwrap();
                    stack.push(load(address));
                }
                DW_OP_CONST1U => {
                    stack.push(u64::from(expression[position]));
                    position += 1;
                }
                DW_OP_CONSTS => stack.push(operand(expression, &mut position, true)),
                DW_OP_DUP => stack.push(*stack.last().unwrap()),
                DW_OP_DROP => {
                    stack.pop().unwrap();
                }
                DW_OP_OVER => stack.push(stack[stack.len() - 2]),
                DW_OP_SWAP => {
                    let top = stack.len() - 1;
                    stack.swap(top - 1, top);
                }
                DW_OP_MINUS => {
                    let subtrahend = stack.pop().unwrap();
                    let difference = stack.pop().unwrap().wrapping_sub(subtrahend);
                    stack.push(difference);
                }
                DW_OP_PLUS => {
                    let addend = stack.pop().unwrap();
                    let sum = stack.pop().unwrap().wrapping_add(addend);
                    stack.push(sum);
                }
                DW_OP_SHR => {
                    let count = stack.pop().unwrap();
                    let shifted = stack.pop().unwrap() >> count;
                    stack.push(shifted);
                }
                DW_OP_PLUS_UCONST => {
                    let sum = stack.pop().unwrap() + operand(expression, &mut position, false);
                    stack.push(sum);
                }
                DW_OP_BRA | DW_OP_SKIP => {
                    let offset = i16::from_le_bytes([expression[position], expression[position + 1]]);
                    position += 2;
                    if operation == DW_OP_SKIP || stack.pop().unwrap() != 0 {
                        position = position.checked_add_signed(isize::from(offset)).unwrap();
                    }
                }
                _ => {
                    assert_eq!(operation, DW_OP_BREG0 + frame_pointer.0);
                    stack.push(frame_pointer.1.wrapping_add(operand(expression, &mut position, true)));
                }
            }
        }
        assert_eq!(stack.len(), 1);
        stack[0]
    }

    #[test]
    fn the_links_of_the_entry_frame_take_whole_stack_alignments() {
        assert_eq!(links(-16, -8).size(), 16);
        assert_eq!(links(-8, -24).size(), 32);
    }

    #[test]
    fn the_canonical_frame_address_is_above_the_frame_that_the_links_end_at() {
        let directive = links(-16, -8).canonical_frame_address(29, 112);
        // The entry point's frame, which links to itself and returns nowhere.
        let entry = [(0x8000 - 16, 0x8000), (0x8000 - 8, 0)];
        assert_eq!(evaluate(&directive, (29, 0x8000), &entry), 0x8000 + 112);

        // A frame that the entry point's frame is the caller of, and two frames of functions below it.
        let mut memory = entry.to_vec();
        memory.extend([(0x7000 - 16, 0x8000), (0x7000 - 8, 0)]);
        memory.extend([(0x6000 - 16, 0x7000), (0x6000 - 8, 0x1234)]);
        memory.extend([(0x5000 - 16, 0x6000), (0x5000 - 8, 0x5678)]);
        assert_eq!(evaluate(&directive, (29, 0x7000), &memory), 0x8000 + 112);
        assert_eq!(evaluate(&directive, (29, 0x5000), &memory), 0x8000 + 112);
    }

    #[test]
    fn the_canonical_frame_address_follows_links_at_any_offsets() {
        let directive = links(-8, -24).canonical_frame_address(6, 16);
        let memory = [
            (0x8000 - 8, 0x8000),
            (0x8000 - 24, 0),
            (0x7000 - 8, 0x8000),
            (0x7000 - 24, 0x1234),
        ];
        assert_eq!(evaluate(&directive, (6, 0x7000), &memory), 0x8000 + 16);
    }

    #[test]
    fn the_links_end_at_a_frame_whose_caller_is_not_above_it() {
        let directive = links(-16, -8).canonical_frame_address(29, 112);
        // Two frames that each have the other for their caller.
        let circle = [
            (0x5000 - 16, 0x6000),
            (0x5000 - 8, 0x1234),
            (0x6000 - 16, 0x5000),
            (0x6000 - 8, 0x5678),
        ];
        assert_eq!(evaluate(&directive, (29, 0x5000), &circle), 0x6000 + 112);

        // A frame that is its own caller, as the entry point's frame is, but that returns somewhere.
        let own_caller = [(0x5000 - 16, 0x5000), (0x5000 - 8, 0x1234)];
        assert_eq!(evaluate(&directive, (29, 0x5000), &own_caller), 0x5000 + 112);
    }

    #[test]
    fn the_canonical_frame_address_is_a_definition_by_expression() {
        // DW_CFA_def_cfa_expression of 42 bytes: DW_OP_breg29 0, DW_OP_skip +20, DW_OP_dup, DW_OP_consts -16,
        // DW_OP_plus, DW_OP_deref, DW_OP_over, DW_OP_over, DW_OP_minus, DW_OP_const1u 63, DW_OP_shr, DW_OP_bra +4,
        // DW_OP_drop, DW_OP_skip +17, DW_OP_swap, DW_OP_drop, DW_OP_dup, DW_OP_consts -8, DW_OP_plus, DW_OP_deref,
        // DW_OP_bra -28, DW_OP_dup, DW_OP_consts -16, DW_OP_plus, DW_OP_deref, DW_OP_swap, DW_OP_drop,
        // DW_OP_plus_uconst 112.
        assert_eq!(
            links(-16, -8).canonical_frame_address(29, 112),
            "    .cfi_escape 0x0f, 0x2a, 0x8d, 0x00, 0x2f, 0x14, 0x00, 0x12, 0x11, 0x70, 0x22, 0x06, 0x14, 0x14, 0x1c, \
             0x08, 0x3f, 0x25, 0x28, 0x04, 0x00, 0x13, 0x2f, 0x11, 0x00, 0x16, 0x13, 0x12, 0x11, 0x78, 0x22, 0x06, \
             0x28, 0xe4, 0xff, 0x12, 0x11, 0x70, 0x22, 0x06, 0x16, 0x13, 0x23, 0x70"
        );
    }
}
