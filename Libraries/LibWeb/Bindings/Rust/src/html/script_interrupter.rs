/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Stopping the script of an agent for good, from its own thread or from any other.
//!
//! C++ (HTML/Scripting/ScriptAbortHandle.cpp) keeps what else aborting script takes, such as failing the sync requests
//! of the agent's thread and waking its event loop, and holds a ScriptInterrupter for the VM of the agent, which it may
//! outlive.

use std::sync::{Mutex, PoisonError};

use libjs_rust::api::Vm;

/// What stops the script of the VM of the thread that created it, until the VM goes away.
pub struct ScriptInterrupter {
    vm: Mutex<Option<VmPointer>>,
}

struct VmPointer(*const Vm);

// SAFETY: Other threads only call Vm::request_interrupt() through the pointer, which any thread may call, and only
//         while the VM is alive, which the mutex ensures, as the VM's thread detaches the interrupter before the VM goes
//         away.
unsafe impl Send for VmPointer {}

/// A new interrupter for the VM of this thread, which the caller owns.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_create_script_interrupter() -> *mut ScriptInterrupter {
    Box::into_raw(Box::new(ScriptInterrupter {
        vm: Mutex::new(Some(VmPointer(Vm::of_this_thread()))),
    }))
}

/// Frees the interrupter.
///
/// # Safety
///
/// The interrupter must be one that web_html_create_script_interrupter() created, which nothing uses after this.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_destroy_script_interrupter(interrupter: *mut ScriptInterrupter) {
    // SAFETY: The caller gives up the interrupter.
    drop(unsafe { Box::from_raw(interrupter) });
}

/// Stops script on the VM for good, see Vm::request_interrupt(), and returns true, or returns false if the VM went away.
/// Any thread may call this.
///
/// # Safety
///
/// The interrupter must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_script_interrupter_interrupt(interrupter: *const ScriptInterrupter) -> bool {
    // SAFETY: The caller passes a live interrupter.
    let vm = unsafe { &*interrupter }
        .vm
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let Some(vm) = vm.as_ref() else {
        return false;
    };
    // SAFETY: The VM is alive while the interrupter is attached to it, which the lock keeps it.
    unsafe { &*vm.0 }.request_interrupt();
    true
}

/// Detaches the interrupter from its VM, which the VM's thread does before the VM goes away.
///
/// # Safety
///
/// The interrupter must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_script_interrupter_detach(interrupter: *const ScriptInterrupter) {
    // SAFETY: The caller passes a live interrupter.
    unsafe { &*interrupter }
        .vm
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
}

/// Whether script on the VM of this thread was stopped.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_script_interrupt_requested() -> bool {
    Vm::of_this_thread().interrupt_requested()
}

/// Stops script on the VM of this thread for good.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_request_script_interrupt() {
    Vm::of_this_thread().request_interrupt();
}
