/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How a walk of the native stack gets from a frame of WebAssembly code to its caller. Such a frame keeps the
//! caller's frame pointer and the address it returns to in its header, below the frame pointer (see abi.rs), and an
//! interpreted frame returns to an instruction, not to machine code.
//!
//! The walker keeps to what `ak::stack::add_stack_frame_walker` asks of one.

use super::{interpreter, jit};
use crate::abi::{FRAME_HEADER_SIZE, FRAME_RETURN_IP, FRAME_SAVED_FP};
use ak::stack::{ReadWords, StackFrame};
use std::ffi::c_void;

/// The caller's frame pointer, then the address the frame returns to: the order a frame header has them in, and a
/// native frame record too.
type FrameRecord = [usize; 2];

const _: () = assert!(FRAME_RETURN_IP == FRAME_SAVED_FP + 8);

/// Frame pointers are multiples of this (see abi.rs).
const FRAME_ALIGNMENT: usize = 16;

/// How far above an interpreted frame a walk looks for the frame that entered the interpreter. That is the size of a
/// thread's stack: LibThreading makes stacks of 8 MiB, which is also the usual limit of the main thread's. Frames are
/// at least their headers apart, so this bounds the headers that a walk reads too.
const MAX_STACK_SIZE: usize = 8 << 20;

/// Which code a frame runs.
#[derive(Clone, Copy)]
enum FrameCode {
    /// The interpreter's handlers. The frames from this one up to the first one that returns nowhere return to
    /// instructions.
    Interpreter,
    /// A compiled function or a stub, which returns to machine code.
    Compiled,
}

impl FrameCode {
    fn at(program_counter: usize) -> Option<Self> {
        if interpreter::runs_in_interpreted_frame(program_counter) {
            return Some(Self::Interpreter);
        }
        if jit::runs_in_compiled_frame(program_counter) {
            return Some(Self::Compiled);
        }
        None
    }

    /// The frame record that leads to the caller of the frame at `frame_pointer`, which runs this code, or `None`
    /// where memory does not hold what the code left there.
    fn caller_record(self, frame_pointer: usize, read: impl Fn(usize) -> Option<FrameRecord>) -> Option<FrameRecord> {
        let header = |frame: usize| read(frame.wrapping_add_signed(FRAME_SAVED_FP));
        match self {
            Self::Compiled => header(frame_pointer),
            Self::Interpreter => {
                let mut frame = frame_pointer;
                loop {
                    let [saved_frame_pointer, return_ip] = header(frame)?;
                    if saved_frame_pointer % FRAME_ALIGNMENT != 0 {
                        return None;
                    }
                    // Returning nowhere names the interpreter's own frame as the caller (see frame_links.rs in Flap).
                    if return_ip == 0 {
                        return read(saved_frame_pointer);
                    }
                    // A frame is at least its header below its caller. A link that says otherwise was overwritten, and
                    // may lead a walk in circles.
                    let is_above_header = saved_frame_pointer
                        .checked_sub(frame)
                        .is_some_and(|distance| distance >= FRAME_HEADER_SIZE);
                    if !is_above_header || saved_frame_pointer - frame_pointer > MAX_STACK_SIZE {
                        return None;
                    }
                    frame = saved_frame_pointer;
                }
            }
        }
    }
}

/// The engine's `ak::stack::StackFrameWalker`.
unsafe extern "C" fn walk_frame(
    program_counter: usize,
    frame_pointer: usize,
    read_words: ReadWords,
    reader_context: *mut c_void,
    caller: *mut StackFrame,
) -> bool {
    let Some(code) = FrameCode::at(program_counter) else {
        return false;
    };
    let read = |address: usize| {
        let mut words = [0; 2];
        // SAFETY: `words` has room for the two words that the reader fills in.
        unsafe { read_words(reader_context, address, words.as_mut_ptr()) }.then_some(words)
    };
    // A frame whose caller cannot be told is still a frame of this code. Answering false would have the walk read a
    // native frame record at its frame pointer, where it has none, so the answer is a caller that returns to no
    // address, which ends the walk.
    let [previous_frame_pointer, return_address] = code.caller_record(frame_pointer, read).unwrap_or([0, 0]);
    // SAFETY: The walk passes a frame to fill in.
    unsafe {
        *caller = StackFrame {
            previous_frame_pointer,
            return_address,
        };
    }
    true
}

/// Has walks of the native stack ask this copy of the engine about the frames of its code.
pub fn install() {
    // SAFETY: `walk_frame` reads memory only with the reader it is given, and neither allocates nor takes a lock. It
    //         only compares the program counter with the addresses of its code, and only reads at the frame pointer.
    unsafe { ak::stack::add_stack_frame_walker(walk_frame) };
}

#[cfg(test)]
mod tests {
    use super::{FRAME_HEADER_SIZE, FrameCode, FrameRecord, MAX_STACK_SIZE};
    #[cfg(wasm_interpreter)]
    use super::{StackFrame, c_void, interpreter, walk_frame};
    use std::cell::Cell;
    use std::collections::HashMap;

    /// A stack that holds `words` at their addresses, and nothing that can be read anywhere else.
    fn reader(words: &[(usize, usize)]) -> impl Fn(usize) -> Option<FrameRecord> {
        let memory: HashMap<usize, usize> = words.iter().copied().collect();
        move |address| Some([*memory.get(&address)?, *memory.get(&(address + 8))?])
    }

    #[test]
    fn a_compiled_frame_has_its_callers_record_below_its_frame_pointer() {
        let stack = reader(&[(0x1000 - 16, 0x2000), (0x1000 - 8, 0xc0de)]);
        assert_eq!(FrameCode::Compiled.caller_record(0x1000, stack), Some([0x2000, 0xc0de]));
    }

    #[test]
    fn interpreted_frames_lead_to_the_caller_of_the_interpreter() {
        let stack = reader(&[
            // Two interpreted frames, which return to instructions.
            (0x1000 - 16, 0x2000),
            (0x1000 - 8, 0xb17e),
            (0x2000 - 16, 0x3000),
            (0x2000 - 8, 0xb17e),
            // The frame the runtime entered the interpreter with.
            (0x3000 - 16, 0x4000),
            (0x3000 - 8, 0),
            // The interpreter's own frame.
            (0x4000, 0x5000),
            (0x4000 + 8, 0xc0de),
        ]);
        assert_eq!(
            FrameCode::Interpreter.caller_record(0x1000, stack),
            Some([0x5000, 0xc0de])
        );
    }

    #[test]
    fn the_interpreters_own_frame_leads_to_its_caller() {
        let stack = reader(&[
            // The header the interpreter gives its own frame, which names that frame.
            (0x4000 - 16, 0x4000),
            (0x4000 - 8, 0),
            (0x4000, 0x5000),
            (0x4000 + 8, 0xc0de),
        ]);
        assert_eq!(
            FrameCode::Interpreter.caller_record(0x4000, stack),
            Some([0x5000, 0xc0de])
        );
    }

    #[test]
    fn a_walk_ends_where_a_frame_is_not_below_its_caller() {
        let stack = reader(&[
            // An interpreted frame whose header has a caller below it.
            (0x2000 - 16, 0x1000),
            (0x2000 - 8, 0xb17e),
            // What would lead on from there.
            (0x1000 - 16, 0x4000),
            (0x1000 - 8, 0),
            (0x4000, 0x5000),
            (0x4000 + 8, 0xc0de),
        ]);
        assert_eq!(FrameCode::Interpreter.caller_record(0x2000, stack), None);
    }

    #[test]
    fn a_walk_ends_where_a_caller_is_closer_than_a_frame_header() {
        let caller = 0x1000 + FRAME_HEADER_SIZE - 16;
        let words = [
            // An interpreted frame whose header has a caller above it, with too little room for a header between.
            (0x1000 - 16, caller),
            (0x1000 - 8, 0xb17e),
            // What would lead on from there.
            (caller - 16, 0x4000),
            (caller - 8, 0),
            (0x4000, 0x5000),
            (0x4000 + 8, 0xc0de),
        ];
        assert_eq!(FrameCode::Interpreter.caller_record(0x1000, reader(&words)), None);
    }

    #[test]
    fn a_walk_ends_where_a_caller_is_not_aligned() {
        let stack = reader(&[
            // An interpreted frame whose header has a caller at an address that no frame pointer has.
            (0x1000 - 16, 0x2008),
            (0x1000 - 8, 0xb17e),
            // What would lead on from there.
            (0x2008 - 16, 0x4000),
            (0x2008 - 8, 0),
            (0x4000, 0x5000),
            (0x4000 + 8, 0xc0de),
        ]);
        assert_eq!(FrameCode::Interpreter.caller_record(0x1000, stack), None);
    }

    #[test]
    fn a_walk_ends_at_memory_it_cannot_read() {
        let stack = reader(&[
            (0x1000 - 16, 0x2000),
            (0x1000 - 8, 0xb17e),
            // What a header of zeros would lead to, if the header that cannot be read were taken for one.
            (0, 0x5000),
            (8, 0xc0de),
        ]);
        assert_eq!(FrameCode::Interpreter.caller_record(0x1000, stack), None);
    }

    #[test]
    fn a_walk_ends_after_more_stack_than_a_thread_has() {
        let headers_read = Cell::new(0);
        // Every header has a caller right above it.
        let endless = |header: usize| {
            headers_read.set(headers_read.get() + 1);
            assert!(
                headers_read.get() <= MAX_STACK_SIZE / FRAME_HEADER_SIZE + 1,
                "the walk does not end"
            );
            Some([header + 16 + FRAME_HEADER_SIZE, 0xb17e])
        };
        assert_eq!(FrameCode::Interpreter.caller_record(0x1000, endless), None);
    }

    /// Reads from the stack that `context` points to, which holds words at their addresses.
    #[cfg(wasm_interpreter)]
    unsafe extern "C" fn read_stack(context: *mut c_void, address: usize, words: *mut usize) -> bool {
        // SAFETY: The context is the stack that the test walks, or null.
        let Some(stack) = (unsafe { context.cast::<HashMap<usize, usize>>().as_ref() }) else {
            return false;
        };
        let (Some(first), Some(second)) = (stack.get(&address), stack.get(&(address + 8))) else {
            return false;
        };
        // SAFETY: The walker passes room for two words.
        unsafe {
            words.write(*first);
            words.add(1).write(*second);
        }
        true
    }

    /// A stack that holds the interpreter's own frame at 0x4000, with the header that names it.
    #[cfg(wasm_interpreter)]
    fn stack_of_the_interpreters_own_frame() -> HashMap<usize, usize> {
        HashMap::from([
            (0x4000 - 16, 0x4000),
            (0x4000 - 8, 0),
            (0x4000, 0x5000),
            (0x4000 + 8, 0xc0de),
        ])
    }

    #[cfg(wasm_interpreter)]
    #[test]
    fn the_walker_reads_with_the_reader_and_the_context_of_the_walk() {
        let handler = interpreter::dispatch_table_entry(0);
        let mut stack = stack_of_the_interpreters_own_frame();
        let mut caller = StackFrame {
            previous_frame_pointer: 0,
            return_address: 0,
        };
        // SAFETY: The reader takes the stack as its context, and the walker fills in the caller.
        let knows_frame = unsafe { walk_frame(handler, 0x4000, read_stack, (&raw mut stack).cast(), &raw mut caller) };
        assert!(knows_frame);
        assert_eq!(caller.previous_frame_pointer, 0x5000);
        assert_eq!(caller.return_address, 0xc0de);
    }

    #[cfg(wasm_interpreter)]
    #[test]
    fn the_walker_does_not_know_the_interpreters_entry_point_or_its_exit() {
        let (entry_point, end) = interpreter::interpreter_code_range();
        // The exit is the last of the interpreter's code, so the instruction that returns ends where the code does.
        let exit = end - 1;
        let mut stack = stack_of_the_interpreters_own_frame();
        let context = (&raw mut stack).cast();
        let mut caller = StackFrame {
            previous_frame_pointer: 0,
            return_address: 0,
        };
        for program_counter in [entry_point, exit] {
            // SAFETY: The reader takes the stack as its context, and the walker fills in the caller.
            let knows_frame = unsafe { walk_frame(program_counter, 0x4000, read_stack, context, &raw mut caller) };
            assert!(!knows_frame);
        }
    }
}
