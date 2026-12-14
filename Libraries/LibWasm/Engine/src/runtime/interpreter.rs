/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Entering the interpreter, and turning faulting memory accesses inside it into traps.

use crate::abi::{EntryRecord, OPCODE_CALL_ENTRY, OPCODE_CALL_PENDING, OPCODE_ENTER, OPCODE_EXIT};

/// The code the runtime enters the interpreter at (see `OPCODE_ENTER`).
static ENTRY_CODE: [u8; 3] = [OPCODE_ENTER, OPCODE_CALL_ENTRY, OPCODE_EXIT];

/// The code the interpreter continues at to call a pending tail call (see `OPCODE_CALL_PENDING`).
static CALL_PENDING_CODE: [u8; 1] = [OPCODE_CALL_PENDING];

pub fn call_pending_code() -> u64 {
    CALL_PENDING_CODE.as_ptr() as u64
}

// The interpreter uses the System V calling convention on every x86-64 target, Windows included.
#[cfg(all(wasm_interpreter, not(all(target_arch = "x86_64", windows))))]
unsafe extern "C" {
    fn wasm_interpreter(ip: *const u8, argument: u64);
}

#[cfg(all(wasm_interpreter, target_arch = "x86_64", windows))]
unsafe extern "sysv64" {
    fn wasm_interpreter(ip: *const u8, argument: u64);
}

#[cfg(wasm_interpreter)]
unsafe extern "C" {
    static wasm_interpreter_end: u8;
    /// Where the interpreter's code between its entry point and its exit starts and ends.
    static wasm_interpreter_body: [usize; 2];
    static wasm_interpreter_dispatch_table: [usize; 256];
}

/// Run the function of `record` in the interpreter.
///
/// # Safety
///
/// The record must describe a function of a live instance, its arguments, and room for its results.
pub unsafe fn enter(record: &mut EntryRecord) {
    #[cfg(wasm_interpreter)]
    unsafe {
        wasm_interpreter(ENTRY_CODE.as_ptr(), (record as *mut EntryRecord) as u64);
    }
    #[cfg(not(wasm_interpreter))]
    {
        let _ = &ENTRY_CODE;
        record.trap = crate::abi::TRAP_RUNTIME;
    }
}

#[cfg(wasm_interpreter)]
pub(super) fn interpreter_code_range() -> (usize, usize) {
    (
        wasm_interpreter as *const () as usize,
        &raw const wasm_interpreter_end as usize,
    )
}

/// Whether the code at `address` runs in a frame with an interpreted function's header, as the interpreter's code
/// between its entry point and its exit does. The entry point and the exit run in a native frame: the header is not
/// there yet in the one, and may be overwritten in the other. Async-signal-safe.
#[cfg(wasm_interpreter)]
pub fn runs_in_interpreted_frame(address: usize) -> bool {
    let [start, end] = unsafe { wasm_interpreter_body };
    (start..end).contains(&address)
}

/// The handler of a primary opcode.
#[cfg(wasm_interpreter)]
pub fn dispatch_table_entry(opcode: u8) -> usize {
    unsafe { wasm_interpreter_dispatch_table[usize::from(opcode)] }
}

#[cfg(wasm_interpreter)]
fn memory_fault_handler() -> usize {
    dispatch_table_entry(crate::abi::OPCODE_MEMORY_FAULT)
}

/// The CPU features the interpreter's code uses: SSSE3, SSE4.1, SSE4.2 and POPCNT, and LZCNT and BMI1 where the build
/// targets them (see build.rs), on x86-64, and NEON, and LSE where the build targets it, on AArch64. A CPU without them
/// would fault or compute wrong results (lzcnt runs as bsr on older CPUs), so the engine refuses to start instead.
pub fn check_cpu_features() {
    let missing = missing_interpreter_cpu_features();
    assert!(
        missing.is_empty(),
        "The WebAssembly engine needs CPU features this machine lacks: {}",
        missing.join(", ")
    );
}

/// Whether the CPU has the JIT's baseline features. On x86-64, optional AVX, BMI and LZCNT instructions are selected
/// at runtime; SSE4.2 and POPCNT suffice for both tiers. On AArch64, the LSE atomics are selected at runtime, and NEON
/// suffices.
pub fn cpu_supports_jit() -> bool {
    missing_jit_cpu_features().is_empty()
}

#[cfg(target_arch = "x86_64")]
use std::arch::is_x86_feature_detected as is_cpu_feature_detected;

#[cfg(target_arch = "aarch64")]
use std::arch::is_aarch64_feature_detected as is_cpu_feature_detected;

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
macro_rules! missing_cpu_features {
    ($($feature:tt),+) => {{
        let mut missing = Vec::new();
        $(if !is_cpu_feature_detected!($feature) {
            missing.push($feature);
        })+
        missing
    }};
}

#[cfg(target_arch = "x86_64")]
fn missing_interpreter_cpu_features() -> Vec<&'static str> {
    let mut missing = missing_cpu_features!("ssse3", "sse4.1", "sse4.2", "popcnt");
    if cfg!(target_feature = "lzcnt") {
        missing.extend(missing_cpu_features!("lzcnt"));
    }
    if cfg!(target_feature = "bmi1") {
        missing.extend(missing_cpu_features!("bmi1"));
    }
    missing
}

#[cfg(target_arch = "x86_64")]
fn missing_jit_cpu_features() -> Vec<&'static str> {
    missing_cpu_features!("ssse3", "sse4.1", "sse4.2", "popcnt")
}

#[cfg(target_arch = "aarch64")]
fn missing_interpreter_cpu_features() -> Vec<&'static str> {
    let mut missing = missing_cpu_features!("neon");
    if cfg!(target_feature = "lse") {
        missing.extend(missing_cpu_features!("lse"));
    }
    missing
}

#[cfg(target_arch = "aarch64")]
fn missing_jit_cpu_features() -> Vec<&'static str> {
    missing_cpu_features!("neon")
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
fn missing_interpreter_cpu_features() -> Vec<&'static str> {
    Vec::new()
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
fn missing_jit_cpu_features() -> Vec<&'static str> {
    Vec::new()
}

/// The lowest address the interpreter's frames may use on the current thread, leaving `reserve` bytes below it.
pub fn stack_limit(reserve: usize) -> u64 {
    if let Some(lowest) = ak::stack::lowest_address_of_this_thread() {
        return (lowest + reserve) as u64;
    }
    // NB: Without the stack's bounds, the limit is a mebibyte below wherever this is called from, which depends on the
    //     caller.
    let marker = 0u8;
    let current = &raw const marker as usize;
    (current.saturating_sub(1024 * 1024) + reserve) as u64
}

#[cfg(all(wasm_interpreter, unix))]
mod fault {
    use super::{interpreter_code_range, memory_fault_handler};
    use crate::runtime::memory::is_in_any_reservation;
    use std::sync::Once;

    static INSTALL: Once = Once::new();
    static mut PREVIOUS_SIGSEGV: libc::sigaction = unsafe { std::mem::zeroed() };
    static mut PREVIOUS_SIGBUS: libc::sigaction = unsafe { std::mem::zeroed() };

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    unsafe fn instruction_pointer(context: *mut libc::c_void) -> *mut usize {
        unsafe {
            let context = context.cast::<libc::ucontext_t>();
            (&raw mut (*context).uc_mcontext.gregs[libc::REG_RIP as usize]).cast()
        }
    }

    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    unsafe fn instruction_pointer(context: *mut libc::c_void) -> *mut usize {
        unsafe {
            let context = context.cast::<libc::ucontext_t>();
            (&raw mut (*context).uc_mcontext.pc).cast()
        }
    }

    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    unsafe fn instruction_pointer(context: *mut libc::c_void) -> *mut usize {
        unsafe {
            let context = context.cast::<libc::ucontext_t>();
            (&raw mut (*(*context).uc_mcontext).__ss.__rip).cast()
        }
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    unsafe fn instruction_pointer(context: *mut libc::c_void) -> *mut usize {
        unsafe {
            let context = context.cast::<libc::ucontext_t>();
            (&raw mut (*(*context).uc_mcontext).__ss.__pc).cast()
        }
    }

    unsafe fn forward(signal: i32, info: *mut libc::siginfo_t, context: *mut libc::c_void) {
        unsafe {
            let previous = if signal == libc::SIGSEGV {
                &raw const PREVIOUS_SIGSEGV
            } else {
                &raw const PREVIOUS_SIGBUS
            };
            let previous = &*previous;
            if previous.sa_flags & libc::SA_SIGINFO != 0 && previous.sa_sigaction > libc::SIG_IGN {
                let handler: extern "C" fn(i32, *mut libc::siginfo_t, *mut libc::c_void) =
                    std::mem::transmute(previous.sa_sigaction);
                handler(signal, info, context);
                return;
            }
            if previous.sa_sigaction > libc::SIG_IGN {
                let handler: extern "C" fn(i32) = std::mem::transmute(previous.sa_sigaction);
                handler(signal);
                return;
            }
            // Return with the default action in place, so that the faulting access faults again and kills the
            // process as it would have without us.
            libc::signal(signal, libc::SIG_DFL);
        }
    }

    extern "C" fn handle_fault(signal: i32, info: *mut libc::siginfo_t, context: *mut libc::c_void) {
        unsafe {
            let pc = instruction_pointer(context);
            let (start, end) = interpreter_code_range();
            let address = (*info).si_addr() as usize;
            if (start..end).contains(&*pc) && is_in_any_reservation(address) {
                // The handlers keep their frame in the pinned registers, so the trap handler can find the
                // execution context of the access from the frame pointer.
                *pc = memory_fault_handler();
                return;
            }
            if is_in_any_reservation(address) && crate::runtime::jit::redirect_fault(context) {
                return;
            }
            forward(signal, info, context);
        }
    }

    pub fn install() {
        INSTALL.call_once(|| unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = handle_fault as *const () as usize;
            action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
            libc::sigemptyset(&raw mut action.sa_mask);
            libc::sigaction(libc::SIGSEGV, &raw const action, &raw mut PREVIOUS_SIGSEGV);
            libc::sigaction(libc::SIGBUS, &raw const action, &raw mut PREVIOUS_SIGBUS);
        });
    }
}

/// Windows reports faults to vectored exception handlers before it looks for handlers in the faulting thread's frames.
#[cfg(all(wasm_interpreter, windows))]
mod fault {
    use super::{interpreter_code_range, memory_fault_handler};
    use crate::runtime::memory::is_in_any_reservation;
    use std::ffi::c_void;
    use std::sync::Once;

    const EXCEPTION_ACCESS_VIOLATION: u32 = 0xc000_0005;
    const EXCEPTION_CONTINUE_EXECUTION: i32 = -1;
    const EXCEPTION_CONTINUE_SEARCH: i32 = 0;
    /// Where Rip is in the x86-64 CONTEXT structure.
    const CONTEXT_RIP_OFFSET: usize = 0xf8;

    #[repr(C)]
    struct ExceptionRecord {
        code: u32,
        flags: u32,
        record: *mut ExceptionRecord,
        address: *mut c_void,
        parameter_count: u32,
        /// For access violations, whether the access was a write, and the address it accessed.
        information: [usize; 15],
    }

    #[repr(C)]
    struct ExceptionPointers {
        record: *mut ExceptionRecord,
        context: *mut u8,
    }

    unsafe extern "system" {
        fn AddVectoredExceptionHandler(
            first: u32,
            handler: unsafe extern "system" fn(*mut ExceptionPointers) -> i32,
        ) -> *mut c_void;
    }

    static INSTALL: Once = Once::new();

    unsafe extern "system" fn handle_exception(pointers: *mut ExceptionPointers) -> i32 {
        unsafe {
            let record = &*(*pointers).record;
            if record.code != EXCEPTION_ACCESS_VIOLATION || record.parameter_count < 2 {
                return EXCEPTION_CONTINUE_SEARCH;
            }
            let pc = (*pointers).context.add(CONTEXT_RIP_OFFSET).cast::<usize>();
            let (start, end) = interpreter_code_range();
            if (start..end).contains(&*pc) && is_in_any_reservation(record.information[1]) {
                // The handlers keep their frame in the pinned registers, so the trap handler can find the
                // execution context of the access from the frame pointer.
                *pc = memory_fault_handler();
                return EXCEPTION_CONTINUE_EXECUTION;
            }
            if is_in_any_reservation(record.information[1])
                && crate::runtime::jit::redirect_fault((*pointers).context.cast())
            {
                return EXCEPTION_CONTINUE_EXECUTION;
            }
            EXCEPTION_CONTINUE_SEARCH
        }
    }

    pub fn install() {
        INSTALL.call_once(|| unsafe {
            AddVectoredExceptionHandler(1, handle_exception);
        });
    }
}

pub fn install_fault_handler() {
    #[cfg(wasm_interpreter)]
    fault::install();
}

// The unwind codes of Windows have no way to follow the links between the interpreter's frames.
#[cfg(all(test, wasm_interpreter, unix))]
mod tests {
    use crate::runtime::test_backtrace::functions_of_frames;
    use crate::runtime::{ExternValue, FunctionAddress, MarkedValues, Store, Trap, Value};
    use crate::types::FuncType;
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::Arc;

    #[inline(never)]
    fn enter(store: &mut Store, function: FunctionAddress) {
        assert_eq!(store.invoke(function, &[]), Ok(MarkedValues::default()));
    }

    #[test]
    fn a_backtrace_from_below_the_interpreter_reaches_the_code_that_entered_it() {
        let mut store = Store::new();
        store.disable_jit();

        let outer: Rc<Cell<Option<FunctionAddress>>> = Rc::default();
        let entries_left = Cell::new(1);
        let reached_enter = Rc::new(Cell::new(false));
        let host = {
            let outer = outer.clone();
            let reached_enter = reached_enter.clone();
            move |store: &mut Store, _: &[Value]| -> Result<MarkedValues, Trap> {
                // Enter the interpreter once more from below it, so that the backtrace has two entries to get past.
                if entries_left.get() > 0 {
                    entries_left.set(entries_left.get() - 1);
                    store.invoke(outer.get().unwrap(), &[])?;
                    return Ok(MarkedValues::default());
                }
                let enter = enter as fn(&mut Store, FunctionAddress) as usize;
                reached_enter.set(functions_of_frames().contains(&enter));
                Ok(MarkedValues::default())
            }
        };
        let host_type = FuncType {
            params: vec![],
            results: vec![],
        };
        let host = store.allocate_host_function(host_type, Rc::new(host));

        // The module's `outer` calls the host function.
        let module = crate::compile(include_bytes!("../../tests/fixtures/nested_traps.wasm")).unwrap();
        let instance = store
            .instantiate(Arc::new(module), &[ExternValue::Function(host)])
            .unwrap();
        let Some(ExternValue::Function(function)) = store.instance(instance).export("outer") else {
            panic!("no function export outer");
        };
        outer.set(Some(function));

        enter(&mut store, function);
        assert!(reached_enter.get());
    }
}
