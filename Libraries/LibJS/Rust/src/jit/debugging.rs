/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! JIT code while a debugger is attached.
//!
//! Attaching a debugger only changes what code is compiled: code compiled for a debugger keeps what it has to show, can
//! be left after every instruction that runs other code, and leaves for the interpreter at debugger statements. Code runs
//! in the interpreter instead only where the debugger has to see each instruction or exception (see
//! `Debugger::must_interpret()`) and where it has a breakpoint. The debugger runs on the thread of the code, so compiled
//! code only has to notice that while it is suspended in other code, and checks nothing: it is patched to leave.

use core::ops::ControlFlow;

use super::code::CompileState;
use super::executable_of;
use crate::bytecode::executable::Executable;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;

/// The most variables times bytes of bytecode of the code that is compiled for a debugger. Such code lists every variable
/// in scope at every place that it can leave, so the compile takes memory and time in proportion to this.
const MAX_VARIABLES_TIMES_BYTECODE_SIZE: usize = 1 << 24;

/// Whether `executable` runs in the interpreter because of a debugger, which then is not compiled.
pub(super) fn must_interpret(vm: &Vm, executable: &Executable) -> bool {
    if !vm.debugging_enabled() {
        return false;
    }
    let variable_count = executable.local_variable_names().len() + executable.argument_variable_names().len();
    executable.has_debugger_breakpoints()
        || variable_count.saturating_mul(executable.bytecode().len()) > MAX_VARIABLES_TIMES_BYTECODE_SIZE
        || vm.must_interpret_for_debugger()
}

/// Has the frames that run the code of `executable` leave it as soon as it continues, and keeps other frames from
/// entering it.
pub(super) fn leave_code(vm: &Vm, executable: Gc<Executable>) {
    let Some(code) = executable.jit_code(vm) else {
        return;
    };
    code.invalidate();
    if executable.jit_compile_state() == CompileState::Installed {
        executable.discard_jit_code_for_debugger(vm);
    }
}

/// Discards the code that was compiled before a debugger was attached, which cannot show it anything, or for a debugger
/// that was detached.
pub fn did_attach_or_detach_debugger(vm: &Vm) {
    vm.for_each_executable(|executable| leave_code(vm, executable));
}

/// Discards the code that runs `executable`, which got its first breakpoint, or that inlined it.
pub fn did_add_first_breakpoint(vm: &Vm, executable: &Executable) {
    vm.for_each_executable(|compiled_executable| {
        let runs_executable = compiled_executable.jit_code(vm).is_some_and(|code| {
            code.snapshot_executables()
                .iter()
                .any(|snapshot| core::ptr::eq(&raw const *snapshot.executable, executable))
        });
        if runs_executable {
            leave_code(vm, compiled_executable);
        }
    });
}

/// Has every frame that JIT code runs continue in the interpreter, which the debugger has to see it in.
pub fn leave_running_code(vm: &Vm) {
    let mut may_keep_running = false;
    vm.for_each_live_execution_context(|frame| {
        if frame.runs_jit_code.get() {
            let executable = executable_of(frame);
            may_keep_running |= !executable.jit_code(vm).is_some_and(|code| code.is_debuggable());
            leave_code(vm, executable);
        }
        ControlFlow::Continue(())
    });
    // NB: A frame that entered its code before the debugger was attached may run on in it, and enters other code without
    //     the runtime.
    if may_keep_running {
        did_attach_or_detach_debugger(vm);
    }
}
