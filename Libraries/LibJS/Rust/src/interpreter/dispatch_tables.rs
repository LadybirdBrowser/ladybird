/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The dispatch tables of the interpreter flapc generates from interpreter.flap, which the interpreter runs each
//! executable's frames with.

use core::ffi::c_void;
use core::sync::atomic::{AtomicPtr, Ordering, fence};

use crate::bytecode::executable::Executable;
use crate::bytecode::instruction::NUM_OPCODES;
use crate::interpreter::vm::Vm;
use crate::jit::InterpreterTier;

/// How many entries a dispatch table has: one per possible opcode byte.
pub const DISPATCH_TABLE_SIZE: usize = 256;

pub type DispatchTable = [*const c_void; DISPATCH_TABLE_SIZE];

// NB: The tables are immutable data in the assembled interpreter.
unsafe extern "C" {
    /// The handlers of the interpreter, indexed by opcode.
    safe static js_interpreter_dispatch_table: DispatchTable;
    /// Every entry checks for breakpoints before running the instruction's handler.
    safe static js_interpreter_debug_dispatch_table: DispatchTable;
}

fn table_address(table: &'static DispatchTable) -> *const c_void {
    table.as_ptr().cast()
}

/// The handlers of the interpreter, indexed by opcode.
pub fn plain_handlers() -> &'static DispatchTable {
    &js_interpreter_dispatch_table
}

/// The handlers of the interpreter.
pub fn plain_dispatch_table() -> *const c_void {
    table_address(plain_handlers())
}

/// The handlers that check for breakpoints and steps, and then run the handler that debugger_check_breakpoint() picks.
pub fn debug_dispatch_table() -> *const c_void {
    table_address(&js_interpreter_debug_dispatch_table)
}

/// The most interpreter tiers there are (see `InterpreterTier`), each of which has a table.
const MAX_TIER_COUNT: usize = 4;

/// The bit in the dispatch table index of an executable with debugger breakpoints, next to its tier. Its frames run with
/// the debug table, while those of other executables run as fast as without a debugger.
pub const HAS_BREAKPOINTS_BIT: u8 = MAX_TIER_COUNT as u8;

/// The index of the VM's own debug table, which every index with HAS_BREAKPOINTS_BIT leads to.
const DEBUG_TABLE_INDEX: usize = MAX_TIER_COUNT;

const TABLE_COUNT: usize = DEBUG_TABLE_INDEX + 1;

/// The dispatch tables a VM's interpreter runs with. They start as copies of the tables above, which are immutable and
/// shared by all VMs, so that another thread can stop this VM's interpreter wherever it is. The table a running
/// interpreter dispatches through lives in a register, out of reach of other threads, but what that table holds is
/// not. That makes the interrupt free for the interpreter (see `Vm::request_interrupt()`): a check at every back edge
/// costs tight loops several percent.
pub struct VmDispatchTables {
    tables: Box<[[AtomicPtr<c_void>; DISPATCH_TABLE_SIZE]; TABLE_COUNT]>,
}

impl VmDispatchTables {
    pub fn new() -> Self {
        Self {
            tables: Box::new(core::array::from_fn(|_| {
                core::array::from_fn(|_| AtomicPtr::new(core::ptr::null_mut()))
            })),
        }
    }

    /// Makes the table at `index` a copy of `source`, and returns it.
    fn copy(&self, index: usize, source: *const c_void) -> *const c_void {
        let table = &self.tables[index];
        // SAFETY: Dispatch tables have DISPATCH_TABLE_SIZE entries, and this only reads the immutable ones.
        let source = unsafe { &*source.cast::<DispatchTable>() };
        for (entry, handler) in table.iter().zip(source) {
            entry.store(handler.cast_mut(), Ordering::Relaxed);
        }
        table.as_ptr().cast()
    }

    /// Makes the interpreter call the fallback handler at its next dispatch in every table, which any thread may do.
    pub fn stop_dispatching(&self) {
        const { assert!((NUM_OPCODES as usize) < DISPATCH_TABLE_SIZE) };
        let fallback_handler = fallback_handler_address().cast_mut();
        for entry in self.tables.iter().flatten() {
            entry.store(fallback_handler, Ordering::Relaxed);
        }
    }
}

impl Default for VmDispatchTables {
    fn default() -> Self {
        Self::new()
    }
}

/// The handler that runs opcodes without one, which is what an interrupted VM runs.
fn fallback_handler_address() -> *const c_void {
    plain_handlers()[DISPATCH_TABLE_SIZE - 1]
}

impl Vm {
    /// Fills in the VM's dispatch tables: copies of the table of each interpreter tier at its index, and the debug
    /// table at the indices with HAS_BREAKPOINTS_BIT. While the debugger checks every instruction, all of them are
    /// copies of the debug table, also for the frames that run already, as they keep the address of their table.
    pub(crate) fn update_dispatch_tables(&self) {
        let checks_every_instruction = self
            .debugger()
            .is_some_and(|debugger| debugger.checks_every_instruction(self));
        let source_of = |table| {
            if checks_every_instruction {
                debug_dispatch_table()
            } else {
                table
            }
        };
        let plain_table = self.own_dispatch_tables.copy(0, source_of(plain_dispatch_table()));
        let debug_table = self.own_dispatch_tables.copy(DEBUG_TABLE_INDEX, debug_dispatch_table());
        for (index, table) in self.head.dispatch_tables.iter().enumerate() {
            let has_breakpoints = index & usize::from(HAS_BREAKPOINTS_BIT) != 0;
            table.set(if has_breakpoints { debug_table } else { plain_table });
        }
        for tier in InterpreterTier::ALL {
            let table = self
                .own_dispatch_tables
                .copy(tier as usize, source_of(self.jit.dispatch_table(tier)));
            self.head.dispatch_tables[tier as usize].set(table);
        }

        // NB: An interrupt that came in while this ran must not get lost.
        fence(Ordering::SeqCst);
        if self.interrupt_requested() {
            self.own_dispatch_tables.stop_dispatching();
        }
    }

    /// The handler that runs an instruction of `executable` with `opcode` once the debugger checked it.
    pub(crate) fn handler_after_debugger_check(&self, executable: &Executable, opcode: u8) -> *const c_void {
        // NB: An interrupt replaced the handlers of all tables.
        if self.interrupt_requested() {
            return fallback_handler_address();
        }
        let table = self.jit.dispatch_table(executable.interpreter_tier());
        // SAFETY: Dispatch tables have DISPATCH_TABLE_SIZE entries, one for each opcode, and these never change.
        unsafe { (*table.cast::<DispatchTable>())[usize::from(opcode)] }
    }
}
