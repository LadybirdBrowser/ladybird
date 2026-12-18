/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#[cfg(windows)]
use std::alloc::{Layout, alloc, dealloc};

use core::cell::Cell;
use core::ptr::NonNull;

use crate::layout::execution_context::ExecutionContext;
use crate::layout::value::Value;
use crate::layout::vm::InterpreterStack;

/// More arguments than any call can pass: a frame holding them wouldn't fit in the interpreter stack, which each argument
/// takes a value's room in.
pub const MAXIMUM_ARGUMENT_COUNT: u64 = (InterpreterStackMemory::SIZE / size_of::<Value>()) as u64;

// NB: GetArgumentCount gives the count as an i32.
const _: () = assert!(MAXIMUM_ARGUMENT_COUNT <= i32::MAX as u64);

/// The memory execution contexts are bump-allocated from, by the runtime and by the interpreter itself.
pub struct InterpreterStackMemory {
    memory: NonNull<u8>,
}

impl InterpreterStackMemory {
    const SIZE: usize = 8 * 1024 * 1024;

    /// What lies past the limit, for allocate_past_limit(). Once a frame is in here, no script can get a frame until it
    /// is gone. So this holds what the steps of a native function nest to at most.
    const RESERVE_SIZE: usize = 64 * 1024;
    #[cfg(windows)]
    const LAYOUT: Layout = match Layout::from_size_align(Self::SIZE, align_of::<ExecutionContext>()) {
        Ok(layout) => layout,
        Err(_) => panic!("the interpreter stack layout is valid"),
    };

    pub fn allocate() -> Self {
        #[cfg(not(windows))]
        {
            // Map the stack anonymously so unused pages are never committed or backed by heap segments until touched.
            // SAFETY: An anonymous private mapping has no preconditions.
            let memory = unsafe {
                libc::mmap(
                    core::ptr::null_mut(),
                    Self::SIZE,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                    -1,
                    0,
                )
            };
            assert!(memory != libc::MAP_FAILED, "mapping the interpreter stack failed");
            Self {
                memory: NonNull::new(memory.cast()).expect("mapped interpreter stack is non-null"),
            }
        }
        #[cfg(windows)]
        {
            // SAFETY: The layout has a non-zero size.
            let memory = unsafe { alloc(Self::LAYOUT) };
            Self {
                memory: NonNull::new(memory).expect("allocate the interpreter stack"),
            }
        }
    }

    pub fn initial_state(&self) -> InterpreterStack {
        let base = self.memory.as_ptr();
        InterpreterStack {
            base: Cell::new(base),
            top: Cell::new(base),
            limit: Cell::new(base.wrapping_add(Self::SIZE - Self::RESERVE_SIZE)),
            next_frame_id: Cell::new(1),
        }
    }
}

impl Drop for InterpreterStackMemory {
    fn drop(&mut self) {
        #[cfg(not(windows))]
        {
            // SAFETY: The memory was mapped with Self::SIZE.
            unsafe { libc::munmap(self.memory.as_ptr().cast(), Self::SIZE) };
        }
        #[cfg(windows)]
        {
            // SAFETY: The memory was allocated with this layout.
            unsafe { dealloc(self.memory.as_ptr(), Self::LAYOUT) };
        }
    }
}

impl InterpreterStack {
    pub fn is_exhausted(&self) -> bool {
        self.top.get() >= self.limit.get()
    }

    /// Allocates a context whose frame has room for `registers_and_locals_count` registers and locals, `constants`
    /// constants and `argument_count` arguments, or returns None if the stack is full.
    pub fn allocate(
        &self,
        registers_and_locals_count: u32,
        constant_count: u32,
        argument_count: u32,
    ) -> Option<NonNull<ExecutionContext>> {
        self.allocate_below(
            self.limit.get(),
            registers_and_locals_count,
            constant_count,
            argument_count,
        )
    }

    /// As allocate(), for a call that must not fail on a stack that is full: it uses the reserve past the limit.
    pub fn allocate_past_limit(
        &self,
        registers_and_locals_count: u32,
        constant_count: u32,
        argument_count: u32,
    ) -> Option<NonNull<ExecutionContext>> {
        self.allocate_below(
            self.base.get().wrapping_add(InterpreterStackMemory::SIZE),
            registers_and_locals_count,
            constant_count,
            argument_count,
        )
    }

    fn allocate_below(
        &self,
        end: *mut u8,
        registers_and_locals_count: u32,
        constant_count: u32,
        argument_count: u32,
    ) -> Option<NonNull<ExecutionContext>> {
        let slot_count = registers_and_locals_count
            .checked_add(constant_count)?
            .checked_add(argument_count)?;
        let size = size_of::<ExecutionContext>() + slot_count as usize * size_of::<Value>();
        let size = size.next_multiple_of(align_of::<ExecutionContext>());
        let top = self.top.get();
        if (end as usize).saturating_sub(top as usize) < size {
            return None;
        }
        let context = top.cast::<ExecutionContext>();
        // SAFETY: The frame fits between top and the end, and nothing else uses that memory.
        unsafe {
            ExecutionContext::initialize_at(context, registers_and_locals_count, slot_count, argument_count);
            self.top.set(top.add(size));
            Some(NonNull::new_unchecked(context))
        }
    }

    /// A new frame id (see ExecutionContext::frame_id).
    pub fn take_next_frame_id(&self) -> u64 {
        let frame_id = self.next_frame_id.get();
        self.next_frame_id.set(frame_id + 1);
        frame_id
    }

    /// Frees every context allocated after `mark` was taken.
    pub fn deallocate(&self, mark: *mut u8) {
        assert!(mark >= self.base.get() && mark <= self.top.get());
        self.top.set(mark);
    }
}
