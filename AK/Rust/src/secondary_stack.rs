/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Stacks other than a thread's own, and the two ways a thread gets onto one: switching to it, which leaves the stack
//! it was on to be switched back to, and calling a function on it, which comes back as any call does.

use crate::region::system;
use core::ffi::{CStr, c_void};
use core::ptr::NonNull;

use arch::call_on_stack;
pub use arch::switch_stacks;

/// What the mappings of stacks are called in /proc/<pid>/smaps.
const MAPPING_NAME: &CStr = c"secondary stack";

/// The bytes below a stack that nothing can access, so that code which runs off its end faults. Compilers touch a
/// frame they set up at least once in this many bytes: GCC for AArch64 takes the longest strides.
const GUARD_SIZE: usize = 64 * 1024;

/// What the top of a stack holds for whatever walks or unwinds its frames: the frame pointer, return address and
/// stack pointer of the code that switched to it, and a word that keeps the stack pointer aligned. From when the
/// stack is prepared until `Stack::link_to_caller()` fills them, the first two are zeros, which ends a walk. The
/// stack pointer is then the record's own address, since an unwinder may read the words below it, where a switch
/// saves registers, before it sees that the walk has ended.
const CALLER_RECORD_WORDS: usize = 4;
const CALLER_FRAME_POINTER: usize = 0;
const CALLER_RETURN_ADDRESS: usize = 1;
const CALLER_STACK_POINTER: usize = 2;

/// The first function that runs on a stack. It leaves with `switch_stacks()`.
pub type Entry = unsafe extern "C" fn(argument: *mut c_void) -> !;

/// A stack, which grows down from its top. Its memory takes up none of the system's until it is used.
pub struct Stack {
    /// Where the address space of the stack starts, which is its guard.
    base: NonNull<u8>,
    /// The bytes of memory above the guard.
    size: usize,
}

impl Stack {
    /// A stack of at least `size` bytes of zeros, or `None` if the system has no address space or memory for one.
    pub fn new(size: usize) -> Option<Self> {
        let size = size.max(1).checked_next_multiple_of(system::page_size())?;
        let reserved = Self::guard_size().checked_add(size)?;
        let base = system::try_reserve(reserved, MAPPING_NAME)?;
        // SAFETY: The range is the part of the reservation above the guard, none of which is memory yet, and nothing
        //         uses the reservation if it cannot be.
        unsafe {
            if !Self::commit(base.add(Self::guard_size()), size) {
                system::release(base, reserved);
                return None;
            }
        }
        Some(Self { base, size })
    }

    fn guard_size() -> usize {
        GUARD_SIZE.next_multiple_of(system::page_size())
    }

    /// Makes a range of a stack's reservation memory, or returns false if the system has none for it.
    ///
    /// # Safety
    ///
    /// The range must be inside a stack's reservation, and not be memory already.
    unsafe fn commit(address: NonNull<u8>, size: usize) -> bool {
        // SAFETY: The caller keeps the contract.
        unsafe {
            if !system::try_commit(address, size) {
                return false;
            }
            // Linux may back the range with huge pages, each of which takes all of its memory once any of it is used.
            // A kernel without them fails the call, which changes nothing.
            #[cfg(target_os = "linux")]
            libc::madvise(address.as_ptr().cast(), size, libc::MADV_NOHUGEPAGE);
        }
        true
    }

    /// The lowest address the stack can grow down to.
    pub fn lowest_address(&self) -> usize {
        self.base.addr().get() + Self::guard_size()
    }

    /// The address the stack grows down from.
    pub fn top(&self) -> usize {
        self.lowest_address() + self.size
    }

    fn caller_record(&self) -> *mut usize {
        // SAFETY: The stack's memory ends where its reservation does, and has room for the record.
        unsafe {
            self.base
                .as_ptr()
                .add(Self::guard_size() + self.size)
                .cast::<usize>()
                .sub(CALLER_RECORD_WORDS)
        }
    }

    /// Makes the stack one that calls `entry` with `argument` when it is first switched to, and returns the stack
    /// pointer to switch to for that.
    ///
    /// # Safety
    ///
    /// Nothing may be running on the stack, and nothing that left it may switch back to it.
    pub unsafe fn prepare(&mut self, entry: Entry, argument: *mut c_void) -> usize {
        let caller_record = self.caller_record();
        // SAFETY: The words are memory at the top of the stack, which nothing else uses.
        unsafe {
            let registers = caller_record.sub(arch::SWITCH_FRAME_WORDS);
            for index in 0..arch::SWITCH_FRAME_WORDS + CALLER_RECORD_WORDS {
                registers.add(index).write(0);
            }
            caller_record
                .add(CALLER_STACK_POINTER)
                .write(caller_record.expose_provenance());
            registers.add(arch::ENTRY).write(entry as usize);
            registers.add(arch::ARGUMENT).write(argument.expose_provenance());
            registers
                .add(arch::FRAME_POINTER)
                .write(caller_record.expose_provenance());
            registers
                .add(arch::RETURN_ADDRESS)
                .write(arch::call_entry as unsafe extern "C" fn() -> ! as usize);
            registers.expose_provenance()
        }
    }

    /// Has whatever walks or unwinds the stack's frames go on with those of the code that switched to it. That holds
    /// until the stack is left: the code a switch goes back to on this stack must call this again before anything
    /// else, since a walk would otherwise go on into frames that may be gone.
    ///
    /// # Safety
    ///
    /// `caller_stack_pointer` must be what the latest switch to this stack stored, and the code that switched must
    /// still be waiting where it did.
    pub unsafe fn link_to_caller(&mut self, caller_stack_pointer: usize) {
        let registers = core::ptr::with_exposed_provenance::<usize>(caller_stack_pointer);
        let caller_record = self.caller_record();
        // SAFETY: The switch saved its registers at the stack pointer it stored, and the record is the stack's own.
        unsafe {
            caller_record
                .add(CALLER_FRAME_POINTER)
                .write(registers.add(arch::FRAME_POINTER).read());
            caller_record
                .add(CALLER_RETURN_ADDRESS)
                .write(registers.add(arch::RETURN_ADDRESS).read());
            caller_record
                .add(CALLER_STACK_POINTER)
                .write(caller_stack_pointer + arch::SWITCH_FRAME_WORDS * size_of::<usize>());
        }
    }

    /// Gives the stack's memory back to the system, except for the `keep` bytes at its top. What it gives back holds
    /// zeros when it is next used.
    ///
    /// # Safety
    ///
    /// Nothing may be running on the stack, and it must be prepared again before anything switches to it.
    pub unsafe fn trim(&mut self, keep: usize) {
        let kept = keep.min(self.size).next_multiple_of(system::page_size());
        let trimmed = self.size - kept;
        if trimmed == 0 {
            return;
        }
        // SAFETY: The range is memory of the stack, which nothing uses, and it is memory again before this returns.
        unsafe {
            let lowest = self.base.add(Self::guard_size());
            system::decommit(lowest, trimmed, MAPPING_NAME);
            assert!(Self::commit(lowest, trimmed), "the system has no memory for a stack");
        }
    }
}

impl Drop for Stack {
    fn drop(&mut self) {
        // SAFETY: The reservation is this stack's, which nothing can use once it is dropped.
        unsafe { system::release(self.base, Self::guard_size() + self.size) };
    }
}

/// Calls `function` on the stack that grows down from `stack_pointer`, and returns what it returns on the caller's
/// stack. A panic in `function` aborts the process: it does not unwind to the caller's stack.
///
/// # Safety
///
/// The memory below `stack_pointer` must be a stack's that nothing else uses during the call, with room for the
/// frames of `function`, the frame of what calls it there, and 56 bytes more.
pub unsafe fn call_closure_on_stack<F: FnOnce() -> R, R>(stack_pointer: usize, function: F) -> R {
    struct Call<F, R> {
        function: Option<F>,
        result: Option<R>,
    }

    unsafe extern "C" fn run<F: FnOnce() -> R, R>(call: *mut c_void) {
        // SAFETY: The call lives in the frame that waits for this to return.
        let call = unsafe { &mut *call.cast::<Call<F, R>>() };
        let function = call.function.take().expect("the function runs once");
        call.result = Some(function());
    }

    let mut call = Call {
        function: Some(function),
        result: None,
    };
    // SAFETY: The caller keeps the contract, and the call outlives the function that fills it in.
    unsafe { call_on_stack(stack_pointer, run::<F, R>, (&raw mut call).cast()) };
    call.result.expect("the function ran")
}

/// The stack pointer that a `call_closure_on_stack()` with `stack_pointer` left the stack it was called on at. That
/// stack is in use from there up to its top for as long as the closure runs.
///
/// # Safety
///
/// `call_closure_on_stack()` must have called its closure with this `stack_pointer`, and the closure must not have
/// returned.
pub unsafe fn stack_pointer_left_by_call_on_stack(stack_pointer: usize) -> usize {
    let frame_record = (stack_pointer & !15) - 32;
    // SAFETY: The call keeps a frame record there until the closure returns, with this in its third word.
    unsafe { core::ptr::with_exposed_provenance::<usize>(frame_record).add(2).read() }
}

#[cfg(target_arch = "aarch64")]
mod arch {
    use core::arch::naked_asm;
    use core::ffi::c_void;

    /// The words `switch_stacks()` saves on the stack it leaves, from the stack pointer it stores: x19 to x30, then
    /// d8 to d15. A new stack starts with its entry in x19, the entry's argument in x20, the stack's caller record
    /// in x29, and `call_entry()` to return to.
    pub const SWITCH_FRAME_WORDS: usize = 20;
    pub const ENTRY: usize = 0;
    pub const ARGUMENT: usize = 1;
    pub const FRAME_POINTER: usize = 10;
    pub const RETURN_ADDRESS: usize = 11;

    /// Where the first switch to a stack returns to: calls the entry with its argument. An unwinder finds the frame
    /// that switched to the stack in the caller record that x29 points at, and the registers of that frame where its
    /// switch saved them.
    #[unsafe(naked)]
    pub unsafe extern "C" fn call_entry() -> ! {
        naked_asm!(
            ".cfi_startproc",
            // The caller's stack pointer is the word at x29 + 16.
            ".cfi_escape 0x0f, 0x03", // DW_CFA_def_cfa_expression, of 3 bytes:
            ".cfi_escape 0x8d, 0x10", // DW_OP_breg29 16
            ".cfi_escape 0x06",       // DW_OP_deref
            // The caller's x29 is at x29.
            ".cfi_escape 0x10, 0x1d, 0x02", // DW_CFA_expression for register 29, of 2 bytes:
            ".cfi_escape 0x8d, 0x00",       // DW_OP_breg29 0
            // The caller's x30 is at x29 + 8.
            ".cfi_escape 0x10, 0x1e, 0x02", // DW_CFA_expression for register 30, of 2 bytes:
            ".cfi_escape 0x8d, 0x08",       // DW_OP_breg29 8
            // The caller's other registers are where its switch saved them, below its stack pointer.
            ".cfi_offset x19, -160",
            ".cfi_offset x20, -152",
            ".cfi_offset x21, -144",
            ".cfi_offset x22, -136",
            ".cfi_offset x23, -128",
            ".cfi_offset x24, -120",
            ".cfi_offset x25, -112",
            ".cfi_offset x26, -104",
            ".cfi_offset x27, -96",
            ".cfi_offset x28, -88",
            ".cfi_offset d8, -64",
            ".cfi_offset d9, -56",
            ".cfi_offset d10, -48",
            ".cfi_offset d11, -40",
            ".cfi_offset d12, -32",
            ".cfi_offset d13, -24",
            ".cfi_offset d14, -16",
            ".cfi_offset d15, -8",
            "mov x0, x20",
            "blr x19",
            "brk #1",
            ".cfi_endproc",
        )
    }

    /// Leaves the stack the caller is on for the one whose stack pointer is at `to`, which carries on from where it
    /// was left, or calls its entry if it never ran. The caller's stack pointer goes to `from`, and the call returns
    /// once something switches to that. It keeps the registers a call keeps. The floating-point control register is
    /// the thread's, whichever stack it is on.
    ///
    /// # Safety
    ///
    /// - `from` must be valid to write a stack pointer to, and `to` to read one from. They may be the same word, which
    ///   is read before it is written.
    /// - The stack pointer at `to` must be the latest that `Stack::prepare()` returned for a stack, or that a switch
    ///   away from it stored, and no switch may have gone to it since. The stack must still exist, and be one that
    ///   this thread prepared or left.
    /// - If nothing ever switches back to the stack that is left, its frames never return. They must then own nothing
    ///   that has to be dropped, and nothing may refer to what is in them.
    #[unsafe(naked)]
    pub unsafe extern "C" fn switch_stacks(from: *mut usize, to: *const usize) {
        naked_asm!(
            "sub sp, sp, #160",
            "stp x19, x20, [sp, #0]",
            "stp x21, x22, [sp, #16]",
            "stp x23, x24, [sp, #32]",
            "stp x25, x26, [sp, #48]",
            "stp x27, x28, [sp, #64]",
            "stp x29, x30, [sp, #80]",
            "stp d8, d9, [sp, #96]",
            "stp d10, d11, [sp, #112]",
            "stp d12, d13, [sp, #128]",
            "stp d14, d15, [sp, #144]",
            "ldr x10, [x1]",
            "mov x9, sp",
            "str x9, [x0]",
            "mov sp, x10",
            "ldp x19, x20, [sp, #0]",
            "ldp x21, x22, [sp, #16]",
            "ldp x23, x24, [sp, #32]",
            "ldp x25, x26, [sp, #48]",
            "ldp x27, x28, [sp, #64]",
            "ldp x29, x30, [sp, #80]",
            "ldp d8, d9, [sp, #96]",
            "ldp d10, d11, [sp, #112]",
            "ldp d12, d13, [sp, #128]",
            "ldp d14, d15, [sp, #144]",
            "add sp, sp, #160",
            "ret",
        )
    }

    /// Calls `function` with `argument` on the stack that grows down from `stack_pointer`, and returns on the caller's
    /// stack once it has. It writes nothing below the caller's stack pointer: what it has to keep is on the other
    /// stack, in a frame record that leads back to the caller's frames.
    ///
    /// # Safety
    ///
    /// The memory below `stack_pointer` must be a stack's that nothing else uses during the call, with room for the
    /// frames of `function` and 48 bytes more.
    #[unsafe(naked)]
    pub unsafe extern "C" fn call_on_stack(
        stack_pointer: usize,
        function: unsafe extern "C" fn(*mut c_void),
        argument: *mut c_void,
    ) {
        naked_asm!(
            ".cfi_startproc",
            "and x9, x0, #0xfffffffffffffff0",
            "mov x10, sp",
            "stp x29, x30, [x9, #-32]!",
            "str x10, [x9, #16]",
            // The frame pointer is the first register to leave the caller's stack and the last to come back to it,
            // so the rules below hold at every instruction between.
            "mov x29, x9",
            // The caller's stack pointer is the word at x29 + 16.
            ".cfi_escape 0x0f, 0x03", // DW_CFA_def_cfa_expression, of 3 bytes:
            ".cfi_escape 0x8d, 0x10", // DW_OP_breg29 16
            ".cfi_escape 0x06",       // DW_OP_deref
            // The caller's x29 is at x29.
            ".cfi_escape 0x10, 0x1d, 0x02", // DW_CFA_expression for register 29, of 2 bytes:
            ".cfi_escape 0x8d, 0x00",       // DW_OP_breg29 0
            // The caller's x30 is at x29 + 8.
            ".cfi_escape 0x10, 0x1e, 0x02", // DW_CFA_expression for register 30, of 2 bytes:
            ".cfi_escape 0x8d, 0x08",       // DW_OP_breg29 8
            "mov sp, x9",
            "mov x0, x2",
            "blr x1",
            "ldr x9, [x29, #16]",
            "mov sp, x9",
            "ldp x29, x30, [x29]",
            ".cfi_def_cfa sp, 0",
            ".cfi_restore x29",
            ".cfi_restore x30",
            "ret",
            ".cfi_endproc",
        )
    }
}

#[cfg(target_arch = "x86_64")]
mod arch {
    use core::arch::naked_asm;
    use core::ffi::c_void;

    /// The words `switch_stacks()` saves on the stack it leaves, from the stack pointer it stores: r15, r14, r13,
    /// r12, rbx and rbp, then its return address. A new stack starts with its entry in rbx, the entry's argument in
    /// r12, the stack's caller record in rbp, and `call_entry()` to return to.
    pub const SWITCH_FRAME_WORDS: usize = 7;
    pub const ARGUMENT: usize = 3;
    pub const ENTRY: usize = 4;
    pub const FRAME_POINTER: usize = 5;
    pub const RETURN_ADDRESS: usize = 6;

    /// Where the first switch to a stack returns to: calls the entry with its argument. An unwinder finds the frame
    /// that switched to the stack in the caller record that rbp points at, and the registers of that frame where its
    /// switch saved them.
    #[unsafe(naked)]
    pub unsafe extern "C" fn call_entry() -> ! {
        naked_asm!(
            ".cfi_startproc",
            // The caller's stack pointer is the word at rbp + 16.
            ".cfi_escape 0x0f, 0x03", // DW_CFA_def_cfa_expression, of 3 bytes:
            ".cfi_escape 0x76, 0x10", // DW_OP_breg6 16, which is rbp + 16
            ".cfi_escape 0x06",       // DW_OP_deref
            // The caller's rbp is at rbp.
            ".cfi_escape 0x10, 0x06, 0x02", // DW_CFA_expression for register 6, rbp, of 2 bytes:
            ".cfi_escape 0x76, 0x00",       // DW_OP_breg6 0
            // The caller's return address is at rbp + 8.
            ".cfi_escape 0x10, 0x10, 0x02", // DW_CFA_expression for register 16, the return address, of 2 bytes:
            ".cfi_escape 0x76, 0x08",       // DW_OP_breg6 8
            // The caller's other registers are where its switch saved them, below its stack pointer.
            ".cfi_offset rbx, -24",
            ".cfi_offset r12, -32",
            ".cfi_offset r13, -40",
            ".cfi_offset r14, -48",
            ".cfi_offset r15, -56",
            "mov rdi, r12",
            "call rbx",
            "ud2",
            ".cfi_endproc",
        )
    }

    /// Leaves the stack the caller is on for the one whose stack pointer is at `to`, which carries on from where it
    /// was left, or calls its entry if it never ran. The caller's stack pointer goes to `from`, and the call returns
    /// once something switches to that. It keeps the registers a call keeps, but for the control bits of MXCSR and
    /// the x87 control word, which are the thread's, whichever stack it is on.
    ///
    /// # Safety
    ///
    /// - `from` must be valid to write a stack pointer to, and `to` to read one from. They may be the same word, which
    ///   is read before it is written.
    /// - The stack pointer at `to` must be the latest that `Stack::prepare()` returned for a stack, or that a switch
    ///   away from it stored, and no switch may have gone to it since. The stack must still exist, and be one that
    ///   this thread prepared or left.
    /// - If nothing ever switches back to the stack that is left, its frames never return. They must then own nothing
    ///   that has to be dropped, and nothing may refer to what is in them.
    #[unsafe(naked)]
    pub unsafe extern "C" fn switch_stacks(from: *mut usize, to: *const usize) {
        naked_asm!(
            "push rbp",
            "push rbx",
            "push r12",
            "push r13",
            "push r14",
            "push r15",
            "mov rax, [rsi]",
            "mov [rdi], rsp",
            "mov rsp, rax",
            "pop r15",
            "pop r14",
            "pop r13",
            "pop r12",
            "pop rbx",
            "pop rbp",
            "ret",
        )
    }

    /// Calls `function` with `argument` on the stack that grows down from `stack_pointer`, and returns on the caller's
    /// stack once it has. It writes nothing below the caller's stack pointer: what it has to keep is on the other
    /// stack, in a frame record that leads back to the caller's frames.
    ///
    /// # Safety
    ///
    /// The memory below `stack_pointer` must be a stack's that nothing else uses during the call, with room for the
    /// frames of `function` and 56 bytes more.
    #[unsafe(naked)]
    pub unsafe extern "C" fn call_on_stack(
        stack_pointer: usize,
        function: unsafe extern "C" fn(*mut c_void),
        argument: *mut c_void,
    ) {
        naked_asm!(
            ".cfi_startproc",
            "and rdi, -16",
            "mov rax, [rsp]",
            "mov [rdi - 32], rbp",
            "mov [rdi - 24], rax",
            "mov [rdi - 16], rsp",
            // The frame pointer is the first register to leave the caller's stack and the last to come back to it,
            // so the rules below hold at every instruction between.
            "lea rbp, [rdi - 32]",
            // The caller's stack pointer before its call is the word at rbp + 16, plus the return address's 8 bytes.
            ".cfi_escape 0x0f, 0x05", // DW_CFA_def_cfa_expression, of 5 bytes:
            ".cfi_escape 0x76, 0x10", // DW_OP_breg6 16, which is rbp + 16
            ".cfi_escape 0x06",       // DW_OP_deref
            ".cfi_escape 0x23, 0x08", // DW_OP_plus_uconst 8
            // The caller's rbp is at rbp.
            ".cfi_escape 0x10, 0x06, 0x02", // DW_CFA_expression for register 6, rbp, of 2 bytes:
            ".cfi_escape 0x76, 0x00",       // DW_OP_breg6 0
            "mov rsp, rbp",
            "mov rdi, rdx",
            "call rsi",
            "mov rsp, [rbp + 16]",
            "mov rbp, [rbp]",
            ".cfi_def_cfa rsp, 8",
            ".cfi_restore rbp",
            "ret",
            ".cfi_endproc",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    const STACK_SIZE: usize = 1024 * 1024;

    #[test]
    fn a_function_called_on_a_stack_runs_there_and_comes_back() {
        struct Call {
            argument: u32,
            result: u32,
            address_of_a_local: usize,
        }

        unsafe extern "C" fn double(call: *mut c_void) {
            let local = 0u8;
            // SAFETY: The test passes a call that outlives this.
            let call = unsafe { &mut *call.cast::<Call>() };
            call.address_of_a_local = &raw const local as usize;
            call.result = call.argument * 2;
        }

        let stack = Stack::new(STACK_SIZE).unwrap();
        let mut call = Call {
            argument: 21,
            result: 0,
            address_of_a_local: 0,
        };
        // SAFETY: Nothing else uses the stack.
        unsafe { call_on_stack(stack.top(), double, (&raw mut call).cast()) };

        assert_eq!(call.result, 42);
        assert!((stack.lowest_address()..stack.top()).contains(&call.address_of_a_local));
    }

    #[test]
    fn a_closure_called_on_a_stack_runs_there_and_returns_what_it_returns() {
        struct Doubled {
            value: u32,
            drops: Rc<Cell<usize>>,
        }

        impl Drop for Doubled {
            fn drop(&mut self) {
                self.drops.set(self.drops.get() + 1);
            }
        }

        let stack = Stack::new(STACK_SIZE).unwrap();
        let argument = Box::new(21u32);
        let drops = Rc::new(Cell::new(0));
        let drops_of_result = drops.clone();

        // SAFETY: Nothing else uses the stack.
        let (result, address_of_a_local) = unsafe {
            call_closure_on_stack(stack.top(), move || {
                let local = 0u8;
                let result = Doubled {
                    value: *argument * 2,
                    drops: drops_of_result,
                };
                (result, &raw const local as usize)
            })
        };

        assert_eq!(result.value, 42);
        assert!((stack.lowest_address()..stack.top()).contains(&address_of_a_local));
        assert_eq!(drops.get(), 0);
        drop(result);
        assert_eq!(drops.get(), 1);
    }

    #[test]
    fn the_stack_pointer_a_call_on_a_stack_left_is_below_the_frame_that_made_the_call() {
        struct Call {
            stack_pointer: usize,
            stack_pointer_left: usize,
        }

        unsafe extern "C" fn note_stack_pointer_left(call: *mut c_void) {
            // SAFETY: The test passes a call that outlives this, with the stack pointer it calls this on.
            unsafe {
                let call = &mut *call.cast::<Call>();
                call.stack_pointer_left = stack_pointer_left_by_call_on_stack(call.stack_pointer);
            }
        }

        #[inline(never)]
        fn address_of_a_local_of_a_callee() -> usize {
            let local = 0u8;
            std::hint::black_box(&raw const local) as usize
        }

        let stack = Stack::new(STACK_SIZE).unwrap();
        // The frame's saved frame pointer and return address are above its locals, and its stack pointer below them.
        let locals = [0u8; 4096];
        let mut call = Call {
            stack_pointer: stack.top() - 8,
            stack_pointer_left: 0,
        };
        // SAFETY: Nothing else uses the stack.
        unsafe { call_on_stack(call.stack_pointer, note_stack_pointer_left, (&raw mut call).cast()) };

        assert!(call.stack_pointer_left <= std::hint::black_box(&locals).as_ptr() as usize);
        assert!(call.stack_pointer_left > address_of_a_local_of_a_callee());
    }

    /// A local of this type has a size, so it is on the stack, where the compiler places it on the understanding
    /// that the stack pointer was aligned when the function was called.
    #[repr(align(16))]
    struct Aligned(u8);

    #[test]
    fn a_function_called_below_an_unaligned_address_has_an_aligned_stack() {
        unsafe extern "C" fn note_address_of_a_local(address: *mut c_void) {
            let local = Aligned(0);
            // SAFETY: The test passes a word that outlives this.
            unsafe { address.cast::<usize>().write(&raw const local.0 as usize) };
        }

        let stack = Stack::new(STACK_SIZE).unwrap();
        let mut address = 0usize;
        // SAFETY: Nothing else uses the stack.
        unsafe { call_on_stack(stack.top() - 8, note_address_of_a_local, (&raw mut address).cast()) };

        assert!((stack.lowest_address()..stack.top()).contains(&address));
        assert_eq!(address % 16, 0);
    }

    #[test]
    fn a_stack_that_was_left_carries_on_from_where_it_was() {
        struct Counter {
            stack_pointer: usize,
            caller_stack_pointer: usize,
            count: u32,
            address_of_a_local: usize,
        }

        unsafe extern "C" fn count(counter: *mut c_void) -> ! {
            let counter = counter.cast::<Counter>();
            // The count lives on this stack, across every switch away from it.
            let mut next = 0;
            loop {
                next += 1;
                // SAFETY: The test passes a counter that outlives the stack, and switches back to carry on.
                unsafe {
                    (*counter).count = next;
                    (*counter).address_of_a_local = &raw const next as usize;
                    switch_stacks(
                        &raw mut (*counter).stack_pointer,
                        &raw const (*counter).caller_stack_pointer,
                    );
                }
            }
        }

        let mut stack = Stack::new(STACK_SIZE).unwrap();
        let mut counter = Counter {
            stack_pointer: 0,
            caller_stack_pointer: 0,
            count: 0,
            address_of_a_local: 0,
        };
        let counter = &raw mut counter;
        // SAFETY: The stack is new, and only the switches below run anything on it.
        unsafe {
            (*counter).stack_pointer = stack.prepare(count, counter.cast());
            for expected in 1..=3 {
                switch_stacks(
                    &raw mut (*counter).caller_stack_pointer,
                    &raw const (*counter).stack_pointer,
                );
                assert_eq!((*counter).count, expected);
            }
            assert!((stack.lowest_address()..stack.top()).contains(&(*counter).address_of_a_local));
        }
    }

    #[test]
    fn a_switch_can_keep_both_stack_pointers_in_one_word() {
        struct Shared {
            other_stack_pointer: usize,
            entered: bool,
        }

        unsafe extern "C" fn enter(shared: *mut c_void) -> ! {
            let shared = shared.cast::<Shared>();
            // SAFETY: The test passes a word that outlives the stack, and never switches back.
            unsafe {
                (*shared).entered = true;
                let other_stack_pointer = &raw mut (*shared).other_stack_pointer;
                switch_stacks(other_stack_pointer, other_stack_pointer);
            }
            unreachable!()
        }

        let mut stack = Stack::new(STACK_SIZE).unwrap();
        let mut shared = Shared {
            other_stack_pointer: 0,
            entered: false,
        };
        let shared = &raw mut shared;
        // SAFETY: The stack is new, and only the switch below runs anything on it.
        unsafe {
            (*shared).other_stack_pointer = stack.prepare(enter, shared.cast());
            let other_stack_pointer = &raw mut (*shared).other_stack_pointer;
            switch_stacks(other_stack_pointer, other_stack_pointer);

            assert!((*shared).entered);
            assert!((stack.lowest_address()..stack.top()).contains(&(*shared).other_stack_pointer));
        }
    }

    #[test]
    fn a_stack_that_is_prepared_again_starts_from_cleared_registers() {
        unsafe extern "C" fn never_runs(_: *mut c_void) -> ! {
            unreachable!()
        }

        let mut stack = Stack::new(STACK_SIZE).unwrap();
        let words = arch::SWITCH_FRAME_WORDS + CALLER_RECORD_WORDS;
        // SAFETY: The words are memory at the top of the stack, which nothing runs on.
        unsafe {
            let registers = stack.caller_record().sub(arch::SWITCH_FRAME_WORDS);
            for index in 0..words {
                registers.add(index).write(usize::MAX);
            }
            let stack_pointer = stack.prepare(never_runs, core::ptr::null_mut());
            assert_eq!(stack_pointer, registers.addr());

            let set = [
                arch::ENTRY,
                arch::FRAME_POINTER,
                arch::RETURN_ADDRESS,
                arch::SWITCH_FRAME_WORDS + CALLER_STACK_POINTER,
            ];
            for index in 0..words {
                assert_eq!(registers.add(index).read() == 0, !set.contains(&index), "word {index}");
            }
        }
    }

    #[test]
    fn trimmed_memory_holds_zeros_and_kept_memory_what_it_held() {
        let mut stack = Stack::new(STACK_SIZE).unwrap();
        let page_size = system::page_size();
        // SAFETY: The addresses are memory of the stack, which nothing runs on.
        unsafe {
            let lowest = stack.base.as_ptr().add(Stack::guard_size()).cast::<u64>();
            let top = lowest.byte_add(stack.size);
            let in_the_highest_page = top.sub(1);
            let below_the_highest_page = top.byte_sub(page_size).sub(1);
            lowest.write(1);
            below_the_highest_page.write(2);
            in_the_highest_page.write(3);

            stack.trim(usize::MAX);
            assert_eq!(lowest.read(), 1);

            stack.trim(1);
            assert_eq!(lowest.read(), 0);
            assert_eq!(below_the_highest_page.read(), 0);
            assert_eq!(in_the_highest_page.read(), 3);
        }
    }

    #[test]
    fn a_size_that_cannot_be_mapped_makes_no_stack() {
        assert!(Stack::new(usize::MAX).is_none());
        assert!(Stack::new(1 << 62).is_none());
    }

    #[test]
    fn a_stack_of_no_size_has_room_to_be_prepared() {
        unsafe extern "C" fn never_runs(_: *mut c_void) -> ! {
            unreachable!()
        }

        let mut stack = Stack::new(0).unwrap();
        // SAFETY: Nothing runs on the stack.
        let stack_pointer = unsafe { stack.prepare(never_runs, core::ptr::null_mut()) };
        assert!((stack.lowest_address()..stack.top()).contains(&stack_pointer));
    }

    #[test]
    fn the_entry_of_a_prepared_stack_has_an_aligned_stack() {
        struct Entered {
            other_stack_pointer: usize,
            address_of_a_local: usize,
        }

        unsafe extern "C" fn note_address_of_a_local(entered: *mut c_void) -> ! {
            let local = Aligned(0);
            let entered = entered.cast::<Entered>();
            // SAFETY: The test passes what outlives the stack, and never switches back.
            unsafe {
                (*entered).address_of_a_local = &raw const local.0 as usize;
                let other_stack_pointer = &raw mut (*entered).other_stack_pointer;
                switch_stacks(other_stack_pointer, other_stack_pointer);
            }
            unreachable!()
        }

        let mut stack = Stack::new(STACK_SIZE).unwrap();
        let mut entered = Entered {
            other_stack_pointer: 0,
            address_of_a_local: 0,
        };
        let entered = &raw mut entered;
        // SAFETY: The stack is new, and only the switch below runs anything on it.
        unsafe {
            (*entered).other_stack_pointer = stack.prepare(note_address_of_a_local, entered.cast());
            let other_stack_pointer = &raw mut (*entered).other_stack_pointer;
            switch_stacks(other_stack_pointer, other_stack_pointer);

            let address = (*entered).address_of_a_local;
            assert!((stack.lowest_address()..stack.top()).contains(&address));
            assert_eq!(address % 16, 0);
        }
    }

    const CALL_ENTRY: unsafe extern "C" fn() -> ! = arch::call_entry;
    const CALL_ON_STACK: unsafe extern "C" fn(usize, unsafe extern "C" fn(*mut c_void), *mut c_void) = call_on_stack;

    /// The function of every frame that the unwinder finds, from the frame of this function on, as the address the
    /// function starts at. The functions written in assembly are known by that and not by name, since the symbol
    /// table of a Mach-O binary has a second name at the address of each.
    #[inline(never)]
    fn functions_of_frames() -> Vec<usize> {
        unsafe extern "C" fn note_function(context: *mut UnwindContext, functions: *mut c_void) -> i32 {
            // SAFETY: The unwinder passes its context and the vector that `functions_of_frames()` gave it.
            unsafe {
                // The unwinder of Linux also reports where a walk ended, which is no frame.
                if _Unwind_GetIP(context) != 0 {
                    (*functions.cast::<Vec<usize>>()).push(_Unwind_GetRegionStart(context));
                }
            }
            0
        }

        let mut functions = Vec::new();
        // SAFETY: The callback gets the vector, which outlives the walk.
        unsafe { _Unwind_Backtrace(note_function, (&raw mut functions).cast()) };
        functions
    }

    /// The frames that a walk has after its frame of `function`.
    fn frames_after(functions: &[usize], function: usize) -> Option<&[usize]> {
        let index = functions.iter().position(|start| *start == function)?;
        Some(&functions[index + 1..])
    }

    #[test]
    fn an_unwinder_in_a_function_called_on_a_stack_goes_on_with_the_frames_of_its_caller() {
        unsafe extern "C" fn unwind(functions: *mut c_void) {
            // SAFETY: The test passes a vector that outlives this.
            unsafe { *functions.cast::<Vec<usize>>() = functions_of_frames() };
        }

        let stack = Stack::new(STACK_SIZE).unwrap();
        let mut from_the_stack = Vec::new();
        // SAFETY: Nothing else uses the stack.
        unsafe { call_on_stack(stack.top(), unwind, (&raw mut from_the_stack).cast()) };
        let from_here = functions_of_frames();

        // A walk from here has the frame of `functions_of_frames()` and then those of this test and its callers.
        let callers = &from_here[1..];
        assert!(!callers.is_empty());
        assert_eq!(frames_after(&from_the_stack, CALL_ON_STACK as usize), Some(callers));
    }

    /// What an entry needs to walk the frames of its stack and switch back.
    struct Switched {
        stack: Stack,
        stack_pointer: usize,
        caller_stack_pointer: usize,
        link_to_caller: bool,
        functions: Vec<usize>,
    }

    unsafe extern "C" fn unwind_and_switch_back(switched: *mut c_void) -> ! {
        let switched = switched.cast::<Switched>();
        // SAFETY: The caller passes what outlives the stack, and waits where it switched until this switches back.
        unsafe {
            if (*switched).link_to_caller {
                (*switched).stack.link_to_caller((*switched).caller_stack_pointer);
            }
            (*switched).functions = functions_of_frames();
            switch_stacks(
                &raw mut (*switched).stack_pointer,
                &raw const (*switched).caller_stack_pointer,
            );
        }
        unreachable!()
    }

    /// What the unwinder finds from the entry of a new stack, after linking the stack to this function if asked to,
    /// and what it finds from this function.
    fn frames_from_a_stack(link_to_caller: bool) -> (Vec<usize>, Vec<usize>) {
        let mut switched = Switched {
            stack: Stack::new(STACK_SIZE).unwrap(),
            stack_pointer: 0,
            caller_stack_pointer: 0,
            link_to_caller,
            functions: Vec::new(),
        };
        let switched = &raw mut switched;
        // SAFETY: The stack is new, and its entry switches back to the stack pointer the switch here stores.
        unsafe {
            (*switched).stack_pointer = (*switched).stack.prepare(unwind_and_switch_back, switched.cast());
            switch_stacks(
                &raw mut (*switched).caller_stack_pointer,
                &raw const (*switched).stack_pointer,
            );
            (core::mem::take(&mut (*switched).functions), functions_of_frames())
        }
    }

    #[test]
    fn an_unwinder_on_a_stack_goes_on_with_the_frames_of_what_switched_to_it() {
        let (from_the_stack, from_what_switched) = frames_from_a_stack(true);

        // A walk from what switched has the frame of `functions_of_frames()` and then its own and its callers'.
        let callers = &from_what_switched[1..];
        assert!(!callers.is_empty());
        assert_eq!(frames_after(&from_the_stack, CALL_ENTRY as usize), Some(callers));
    }

    #[test]
    fn an_unwinder_on_a_stack_that_is_not_linked_ends_at_its_entry() {
        let (from_the_stack, _) = frames_from_a_stack(false);

        assert_eq!(frames_after(&from_the_stack, CALL_ENTRY as usize), Some(&[][..]));
    }

    /// Where a switch stores the stack pointer it leaves, and where it loads the one it goes to.
    #[repr(C)]
    struct Switch {
        from: *mut usize,
        to: *const usize,
    }

    unsafe extern "C" fn do_nothing(_: *mut c_void) {}

    /// An entry that puts another value in every register a switch saves, and switches as its argument says.
    #[cfg(target_arch = "aarch64")]
    #[unsafe(naked)]
    unsafe extern "C" fn overwrite_saved_registers(switch: *mut c_void) -> ! {
        core::arch::naked_asm!(
            "mov x19, #-1",
            "mov x20, #-1",
            "mov x21, #-1",
            "mov x22, #-1",
            "mov x23, #-1",
            "mov x24, #-1",
            "mov x25, #-1",
            "mov x26, #-1",
            "mov x27, #-1",
            "mov x28, #-1",
            "mov x29, #-1",
            "fmov d8, x19",
            "fmov d9, x19",
            "fmov d10, x19",
            "fmov d11, x19",
            "fmov d12, x19",
            "fmov d13, x19",
            "fmov d14, x19",
            "fmov d15, x19",
            "ldr x1, [x0, #8]",
            "ldr x0, [x0]",
            "bl {switch_stacks}",
            "brk #1",
            switch_stacks = sym switch_stacks,
        )
    }

    /// The registers a call keeps on AArch64, x19 to x29 then d8 to d15, after a call of `function` with known values
    /// in them. The function takes its arguments in x0 to x2.
    #[cfg(target_arch = "aarch64")]
    macro_rules! registers_after_calling {
        ($function:ident, $x0:expr, $x1:expr, $x2:expr) => {{
            let mut integers = [0u64; 11];
            let mut floats = [0f64; 8];
            core::arch::asm!(
                // x19 and x29 are the compiler's own, so their values wait on the stack.
                "stp x19, x29, [sp, #-16]!",
                "mov x19, #19",
                "mov x29, #29",
                "bl {function}",
                "mov x9, x19",
                "mov x10, x29",
                "ldp x19, x29, [sp], #16",
                function = sym $function,
                lateout("x9") integers[0],
                lateout("x10") integers[10],
                in("x0") $x0,
                in("x1") $x1,
                in("x2") $x2,
                inout("x20") 20u64 => integers[1],
                inout("x21") 21u64 => integers[2],
                inout("x22") 22u64 => integers[3],
                inout("x23") 23u64 => integers[4],
                inout("x24") 24u64 => integers[5],
                inout("x25") 25u64 => integers[6],
                inout("x26") 26u64 => integers[7],
                inout("x27") 27u64 => integers[8],
                inout("x28") 28u64 => integers[9],
                inout("d8") 8f64 => floats[0],
                inout("d9") 9f64 => floats[1],
                inout("d10") 10f64 => floats[2],
                inout("d11") 11f64 => floats[3],
                inout("d12") 12f64 => floats[4],
                inout("d13") 13f64 => floats[5],
                inout("d14") 14f64 => floats[6],
                inout("d15") 15f64 => floats[7],
                clobber_abi("C"),
            );
            (integers, floats)
        }};
    }

    #[cfg(target_arch = "aarch64")]
    const KEPT_REGISTERS: ([u64; 11], [f64; 8]) = (
        [19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29],
        [8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0, 15.0],
    );

    /// An entry that puts another value in every register a switch saves, and switches as its argument says.
    #[cfg(target_arch = "x86_64")]
    #[unsafe(naked)]
    unsafe extern "C" fn overwrite_saved_registers(switch: *mut c_void) -> ! {
        core::arch::naked_asm!(
            "mov rbx, -1",
            "mov rbp, -1",
            "mov r12, -1",
            "mov r13, -1",
            "mov r14, -1",
            "mov r15, -1",
            "mov rsi, [rdi + 8]",
            "mov rdi, [rdi]",
            // The stack pointer is where a call leaves it, so one more word aligns it for another call.
            "sub rsp, 8",
            "call {switch_stacks}",
            "ud2",
            switch_stacks = sym switch_stacks,
        )
    }

    /// The registers a call keeps on x86-64, rbx, rbp, then r12 to r15, after a call of `function` with known values
    /// in them. The function takes its arguments in rdi, rsi and rdx.
    #[cfg(target_arch = "x86_64")]
    macro_rules! registers_after_calling {
        ($function:ident, $rdi:expr, $rsi:expr, $rdx:expr) => {{
            let mut integers = [0u64; 6];
            core::arch::asm!(
                // rbx and rbp are the compiler's own, so their values wait on the stack.
                "push rbx",
                "push rbp",
                "mov rbx, 3",
                "mov rbp, 6",
                "call {function}",
                "mov rax, rbx",
                "mov rcx, rbp",
                "pop rbp",
                "pop rbx",
                function = sym $function,
                lateout("rax") integers[0],
                lateout("rcx") integers[1],
                in("rdi") $rdi,
                in("rsi") $rsi,
                in("rdx") $rdx,
                inout("r12") 12u64 => integers[2],
                inout("r13") 13u64 => integers[3],
                inout("r14") 14u64 => integers[4],
                inout("r15") 15u64 => integers[5],
                clobber_abi("sysv64"),
            );
            (integers, ())
        }};
    }

    #[cfg(target_arch = "x86_64")]
    const KEPT_REGISTERS: ([u64; 6], ()) = ([3, 6, 12, 13, 14, 15], ());

    #[test]
    fn a_switch_keeps_the_registers_a_call_keeps() {
        let mut stack = Stack::new(STACK_SIZE).unwrap();
        let mut own_stack_pointer = 0usize;
        let mut other_stack_pointer = 0usize;
        let own_stack_pointer = &raw mut own_stack_pointer;
        let other_stack_pointer = &raw mut other_stack_pointer;
        let mut switch = Switch {
            from: other_stack_pointer,
            to: own_stack_pointer,
        };
        // SAFETY: The stack is new, and its entry switches back to the stack pointer the switch here stores.
        let registers = unsafe {
            other_stack_pointer.write(stack.prepare(overwrite_saved_registers, (&raw mut switch).cast()));
            registers_after_calling!(switch_stacks, own_stack_pointer, other_stack_pointer, 0usize)
        };

        assert_eq!(registers, KEPT_REGISTERS);
    }

    #[test]
    fn a_call_on_a_stack_keeps_the_registers_a_call_keeps() {
        let stack = Stack::new(STACK_SIZE).unwrap();
        // SAFETY: Nothing else uses the stack.
        let registers = unsafe {
            registers_after_calling!(
                call_on_stack,
                stack.top(),
                do_nothing as unsafe extern "C" fn(*mut c_void),
                0usize
            )
        };

        assert_eq!(registers, KEPT_REGISTERS);
    }

    #[repr(C)]
    struct UnwindContext {
        _opaque: [u8; 0],
    }

    unsafe extern "C" {
        fn _Unwind_Backtrace(
            note_frame: unsafe extern "C" fn(*mut UnwindContext, *mut c_void) -> i32,
            argument: *mut c_void,
        ) -> i32;
        fn _Unwind_GetGR(context: *mut UnwindContext, register: i32) -> usize;
        fn _Unwind_GetIP(context: *mut UnwindContext) -> usize;
        fn _Unwind_GetRegionStart(context: *mut UnwindContext) -> usize;
    }

    /// What an entry needs to unwind to the frame that switched to its stack and switch back, and what it finds: the
    /// function of the frame the entry was called from, and the registers of the frame after that.
    struct Unwound {
        stack: Stack,
        stack_pointer: usize,
        caller_stack_pointer: usize,
        frames: usize,
        function_that_called_the_entry: usize,
        integers: Vec<u64>,
        floats: Vec<f64>,
    }

    /// The floating-point registers of a frame that a call keeps, where the unwinder can be asked for them.
    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    unsafe fn kept_floats(context: *mut UnwindContext) -> Vec<f64> {
        unsafe extern "C" {
            // The unwinder's context is the cursor of the system's libunwind.
            fn unw_get_fpreg(cursor: *mut UnwindContext, register: i32, value: *mut f64) -> i32;
        }

        let float_of = |register: &f64| {
            let mut value = 0.0;
            // SAFETY: The caller passes a context the unwinder gave it. d8 is register 72, and so on.
            unsafe { unw_get_fpreg(context, 64 + *register as i32, &raw mut value) };
            value
        };
        KEPT_REGISTERS.1.iter().map(float_of).collect()
    }

    /// The same from libgcc's unwinder, which Rust programs use where the C library is glibc. It gives the bits of a
    /// floating-point register as it gives a general one.
    #[cfg(all(target_arch = "aarch64", target_env = "gnu"))]
    unsafe fn kept_floats(context: *mut UnwindContext) -> Vec<f64> {
        let float_of = |register: &f64| {
            // SAFETY: The caller passes a context the unwinder gave it. d8 is register 72, and so on.
            f64::from_bits(unsafe { _Unwind_GetGR(context, 64 + *register as i32) } as u64)
        };
        KEPT_REGISTERS.1.iter().map(float_of).collect()
    }

    #[cfg(not(all(target_arch = "aarch64", any(target_os = "macos", target_env = "gnu"))))]
    unsafe fn kept_floats(_: *mut UnwindContext) -> Vec<f64> {
        Vec::new()
    }

    unsafe extern "C" fn note_registers_past_entry(context: *mut UnwindContext, unwound: *mut c_void) -> i32 {
        // The unwinder carries on for `_URC_NO_REASON` and stops for any other code, such as `_URC_END_OF_STACK`.
        const CARRY_ON: i32 = 0;
        const STOP: i32 = 5;

        let unwound = unwound.cast::<Unwound>();
        // SAFETY: The unwinder passes its context and what `unwind_past_entry()` gave it.
        unsafe {
            (*unwound).frames += 1;
            match (*unwound).frames {
                // The frame of `unwind_past_entry()`.
                1 => CARRY_ON,
                2 => {
                    (*unwound).function_that_called_the_entry = _Unwind_GetRegionStart(context);
                    CARRY_ON
                }
                // The walk ends here whatever it found: the frame pointer that `registers_after_calling!` set leads
                // nowhere.
                _ => {
                    // Every register holds its own number, which is also what the unwinder knows it by.
                    let integer_of = |register: &u64| _Unwind_GetGR(context, *register as i32) as u64;
                    (*unwound).integers = KEPT_REGISTERS.0.iter().map(integer_of).collect();
                    (*unwound).floats = kept_floats(context);
                    STOP
                }
            }
        }
    }

    unsafe extern "C" fn unwind_past_entry(unwound: *mut c_void) -> ! {
        let unwound = unwound.cast::<Unwound>();
        // SAFETY: The test passes what outlives the stack, and waits where it switched until this switches back.
        unsafe {
            (*unwound).stack.link_to_caller((*unwound).caller_stack_pointer);
            _Unwind_Backtrace(note_registers_past_entry, unwound.cast());
            switch_stacks(
                &raw mut (*unwound).stack_pointer,
                &raw const (*unwound).caller_stack_pointer,
            );
        }
        unreachable!()
    }

    #[test]
    fn an_unwinder_past_a_switch_has_the_registers_of_what_switched() {
        let mut unwound = Unwound {
            stack: Stack::new(STACK_SIZE).unwrap(),
            stack_pointer: 0,
            caller_stack_pointer: 0,
            frames: 0,
            function_that_called_the_entry: 0,
            integers: Vec::new(),
            floats: Vec::new(),
        };
        let unwound = &raw mut unwound;
        // SAFETY: The stack is new, and its entry switches back to the stack pointer the switch here stores.
        unsafe {
            (*unwound).stack_pointer = (*unwound).stack.prepare(unwind_past_entry, unwound.cast());
            let _ = registers_after_calling!(
                switch_stacks,
                &raw mut (*unwound).caller_stack_pointer,
                &raw const (*unwound).stack_pointer,
                0usize
            );

            assert_eq!((*unwound).function_that_called_the_entry, CALL_ENTRY as usize);
            assert_eq!((*unwound).integers, KEPT_REGISTERS.0);
            #[cfg(all(target_arch = "aarch64", any(target_os = "macos", target_env = "gnu")))]
            assert_eq!((*unwound).floats, KEPT_REGISTERS.1);
        }
    }
}
