/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the platform's unwinder finds on the stack, for tests of the unwind information of the code that the engine
//! runs.

use core::ffi::c_void;

/// The most frames a walk lists, which ends a walk that goes in circles.
const MAX_FRAMES: usize = 256;

#[cfg(not(windows))]
#[repr(C)]
struct UnwindContext {
    _opaque: [u8; 0],
}

#[cfg(not(windows))]
unsafe extern "C" {
    fn _Unwind_Backtrace(
        note_frame: unsafe extern "C" fn(*mut UnwindContext, *mut c_void) -> i32,
        argument: *mut c_void,
    ) -> i32;
    fn _Unwind_GetIP(context: *mut UnwindContext) -> usize;
    fn _Unwind_GetRegionStart(context: *mut UnwindContext) -> usize;
}

/// The function of every frame that the unwinder finds, from the frame of this function on, as the address the
/// function starts at.
#[cfg(not(windows))]
#[inline(never)]
pub(crate) fn functions_of_frames() -> Vec<usize> {
    unsafe extern "C" fn note_function(context: *mut UnwindContext, functions: *mut c_void) -> i32 {
        const URC_NO_REASON: i32 = 0;
        const URC_END_OF_STACK: i32 = 5;

        // SAFETY: The unwinder passes its context and the vector that `functions_of_frames()` gave it.
        let functions = unsafe { &mut *functions.cast::<Vec<usize>>() };
        // SAFETY: The unwinder passes the context of a frame.
        unsafe {
            // The unwinder of Linux also reports where a walk ended, which is no frame.
            if _Unwind_GetIP(context) != 0 {
                functions.push(_Unwind_GetRegionStart(context));
            }
        }
        if functions.len() == MAX_FRAMES {
            return URC_END_OF_STACK;
        }
        URC_NO_REASON
    }

    let mut functions = Vec::new();
    // SAFETY: The callback gets the vector, which outlives the walk.
    unsafe { _Unwind_Backtrace(note_function, (&raw mut functions).cast()) };
    functions
}

#[cfg(windows)]
#[inline(never)]
pub(crate) fn functions_of_frames() -> Vec<usize> {
    #[repr(C, align(16))]
    struct Context([u8; 1232]);
    #[repr(C)]
    struct RuntimeFunction {
        begin: u32,
        _end: u32,
        _unwind_info: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn RtlCaptureContext(context: *mut Context);
        fn RtlLookupFunctionEntry(pc: u64, image_base: *mut u64, history: *mut c_void) -> *const RuntimeFunction;
        fn RtlVirtualUnwind(
            handler_type: u32,
            image_base: u64,
            pc: u64,
            function: *const RuntimeFunction,
            context: *mut Context,
            handler_data: *mut *mut c_void,
            establisher_frame: *mut u64,
            context_pointers: *mut c_void,
        ) -> *mut c_void;
    }
    const RSP_OFFSET: usize = 0x98;
    const RIP_OFFSET: usize = 0xf8;

    let mut context = Context([0; 1232]);
    let mut functions = Vec::new();
    unsafe {
        let register = |context: &mut Context, offset: usize| context.0.as_mut_ptr().add(offset).cast::<u64>();
        RtlCaptureContext(&raw mut context);
        while functions.len() < MAX_FRAMES {
            let pc = *register(&mut context, RIP_OFFSET);
            if pc == 0 {
                break;
            }
            let mut image_base = 0;
            let function = RtlLookupFunctionEntry(pc, &raw mut image_base, std::ptr::null_mut());
            if function.is_null() {
                functions.push(pc as usize);
                let stack_pointer = *register(&mut context, RSP_OFFSET);
                *register(&mut context, RIP_OFFSET) = *(stack_pointer as *const u64);
                *register(&mut context, RSP_OFFSET) = stack_pointer + 8;
                continue;
            }
            functions.push((image_base + u64::from((*function).begin)) as usize);
            let mut handler_data = std::ptr::null_mut();
            let mut establisher_frame = 0;
            RtlVirtualUnwind(
                0,
                image_base,
                pc,
                function,
                &raw mut context,
                &raw mut handler_data,
                &raw mut establisher_frame,
                std::ptr::null_mut(),
            );
        }
    }
    functions
}
