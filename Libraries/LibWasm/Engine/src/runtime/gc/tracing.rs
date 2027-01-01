/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! LibGC callbacks for WebAssembly objects, exceptions, runtime types, and the store root.

use super::{StoreRoot, StoreRoots, read, rtt_of_cell};
use crate::abi::{
    ARRAY_INLINE_DATA_OFFSET, EXCEPTION_KINDS_OFFSET, EXCEPTION_LENGTH_OFFSET, EXCEPTION_PAYLOAD_OFFSET,
    EXCEPTION_TAG_OFFSET, OBJECT_DATA_OFFSET, OBJECT_LENGTH_OFFSET, RTT_KIND_ARRAY, RTT_KIND_STRUCT, Rtt,
    STORAGE_FUNCTION_REFERENCE, STORAGE_REFERENCE, STRUCT_INLINE_DATA_OFFSET,
};
use crate::runtime::heap::{
    CELL_HEADER_SIZE, CellType, Heap, TRACE_FUNCTION, TRACE_NONE, TRACE_REFERENCE, Visitor, forget_host_object,
    visit_host_object,
};
use crate::runtime::{TagAddress, TagInstance, Trap};
use core::ffi::c_void;
use core::ptr::NonNull;
use libgc_api::capi::GCVisitor;

/// How the collector follows a field of storage `kind`.
fn trace_of_storage(kind: u8) -> u8 {
    match kind {
        STORAGE_REFERENCE => TRACE_REFERENCE,
        STORAGE_FUNCTION_REFERENCE => TRACE_FUNCTION,
        _ => TRACE_NONE,
    }
}

unsafe fn free<T>(pointer: *const T, length: usize) {
    if length != 0 {
        unsafe {
            drop(Box::from_raw(core::ptr::slice_from_raw_parts_mut(
                pointer.cast_mut(),
                length,
            )));
        };
    }
}

fn cell_of_rtt(rtt: *const Rtt) -> *mut u8 {
    rtt.cast::<u8>().cast_mut().wrapping_sub(CELL_HEADER_SIZE)
}

pub(crate) unsafe extern "C" fn rtt_visit_edges(_: *mut c_void, _: *mut GCVisitor) {}

pub(crate) unsafe extern "C" fn rtt_destroy(cell: *mut c_void) {
    unsafe {
        let rtt = &*rtt_of_cell(cell.cast());
        free(rtt.display, rtt.depth as usize + 1);
        let kind_count = if rtt.kind == RTT_KIND_ARRAY {
            1
        } else {
            rtt.field_count as usize
        };
        free(rtt.field_kinds, kind_count);
        let offset_count = if rtt.kind == RTT_KIND_STRUCT {
            rtt.field_count as usize
        } else {
            0
        };
        free(rtt.field_offsets, offset_count);
    }
}

/// The out-of-line data of an object and its size in words, if it has some.
unsafe fn out_of_line_data(cell: *const c_void) -> Option<(*mut u64, usize)> {
    unsafe {
        let data: *mut u64 = read(cell, OBJECT_DATA_OFFSET);
        // NB: The object's type may be gone already while the heap is destroyed, so this cannot ask whether it is an
        //     array. Data outside the heap is never right after the cell header.
        let data_address = data.cast::<u8>().cast_const();
        let cell = cell.cast::<u8>();
        if data_address == cell.add(STRUCT_INLINE_DATA_OFFSET) || data_address == cell.add(ARRAY_INLINE_DATA_OFFSET) {
            return None;
        }
        let block = data.sub(1);
        Some((block, *block as usize + 1))
    }
}

pub(crate) unsafe extern "C" fn object_visit_edges(cell: *mut c_void, visitor: *mut GCVisitor) {
    let visitor = unsafe { Visitor::new(visitor) };
    unsafe {
        visit_host_object(cell, &visitor);
        let rtt: *const Rtt = read(cell, 0);
        visitor.visit_cell(cell_of_rtt(rtt));
        let rtt = &*rtt;
        let data: *const u8 = read(cell, OBJECT_DATA_OFFSET);
        if rtt.kind == RTT_KIND_STRUCT {
            for index in 0..rtt.field_count as usize {
                let trace = trace_of_storage(*rtt.field_kinds.add(index));
                if trace != TRACE_NONE {
                    let field = data.add(*rtt.field_offsets.add(index) as usize).cast::<u64>().read();
                    visitor.visit_value(field, trace);
                }
            }
        } else {
            let trace = trace_of_storage(*rtt.field_kinds);
            if trace != TRACE_NONE {
                let length: u64 = read(cell, OBJECT_LENGTH_OFFSET);
                for index in 0..length as usize {
                    visitor.visit_value(data.cast::<u64>().add(index).read(), trace);
                }
            }
        }
    }
}

pub(crate) unsafe extern "C" fn object_destroy(cell: *mut c_void) {
    unsafe {
        forget_host_object(cell);
        if let Some((block, words)) = out_of_line_data(cell) {
            free(block, words);
        }
    }
}

pub(crate) unsafe extern "C" fn object_external_memory_size(cell: *const c_void) -> usize {
    unsafe { out_of_line_data(cell).map_or(0, |(_, words)| words * 8) }
}

pub(crate) unsafe extern "C" fn exception_visit_edges(cell: *mut c_void, visitor: *mut GCVisitor) {
    let visitor = unsafe { Visitor::new(visitor) };
    unsafe {
        visit_host_object(cell, &visitor);
        let payload: *const u64 = read(cell, EXCEPTION_PAYLOAD_OFFSET);
        let length: u64 = read(cell, EXCEPTION_LENGTH_OFFSET);
        let kinds: *const u8 = read(cell, EXCEPTION_KINDS_OFFSET);
        let tag: *const TagInstance = read(cell, EXCEPTION_TAG_OFFSET);
        // NB: An unfilled exception has none (see allocate_unfilled_exception()).
        if !tag.is_null() {
            visitor.visit_cell(TagAddress::from_ptr(tag).cell());
        }
        for index in 0..length as usize {
            visitor.visit_value(*payload.add(index), *kinds.add(index));
        }
    }
}

pub(crate) unsafe extern "C" fn exception_destroy(cell: *mut c_void) {
    unsafe {
        forget_host_object(cell);
        let length: u64 = read(cell, EXCEPTION_LENGTH_OFFSET);
        free(read::<*const u64>(cell, EXCEPTION_PAYLOAD_OFFSET), length as usize);
        free(read::<*const u8>(cell, EXCEPTION_KINDS_OFFSET), length as usize);
    }
}

#[repr(C, align(16))]
pub(crate) struct StoreRootCell {
    header: [u8; CELL_HEADER_SIZE],
    data: StoreRoots,
}

impl StoreRootCell {
    pub(super) fn allocate(heap: &Heap) -> StoreRoot {
        let cell =
            NonNull::new(heap.allocate_cell(CellType::StoreRoot).cast::<Self>()).expect("LibGC allocates the cell");
        // SAFETY: The cell is allocated and zeroed, and the root keeps it alive from here on.
        unsafe {
            let data = NonNull::new_unchecked(&raw mut (*cell.as_ptr()).data);
            data.write(StoreRoots::default());
            StoreRoot::Gc {
                data,
                _root: libgc_api::ForeignCellRoot::new(cell.cast()),
            }
        }
    }
}

pub(crate) unsafe extern "C" fn store_root_visit_edges(cell: *mut c_void, visitor: *mut GCVisitor) {
    // SAFETY: LibGC visits an initialized store root on its owning thread.
    let roots = unsafe { &(*cell.cast::<StoreRootCell>()).data };
    let visitor = unsafe { Visitor::new(visitor) };
    for &rtt in &roots.rtt_pointers {
        visitor.visit_cell(cell_of_rtt(rtt));
    }
    if let Some(Trap::UncaughtException(exception)) = &roots.pending_trap {
        visitor.visit_cell(*exception as *mut u8);
    }
    roots.marked_lists.trace(&visitor);
    #[cfg(wasm_suspendable_calls)]
    roots
        .running_calls
        .trace(&visitor, unsafe { &*libgc_api::capi::gc_cell_heap(cell) });
}
