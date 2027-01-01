/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! GC objects, exceptions, and runtime types, as cells of the heap (see heap.rs), and how the collector traces them.
//!
//! References in the any hierarchy are encoded so that their kind shows in their low bits: zero is null, an i31 has
//! bit 0 set (its value is in the bits above), a host value converted from an externref has bits 1:0 equal to 0b10,
//! and GC objects and exceptions are the addresses of their cells. Converting between externref and anyref keeps the
//! bits. An embedder's host values must be the addresses of its cells with bit 1 set, which the collector follows as
//! it does any other cell.

use super::heap::{CELL_HEADER_SIZE, CellType, Heap, TRACE_FUNCTION, TRACE_NONE, TRACE_REFERENCE, object_size_class};
use super::{Store, TagAddress, Value};
pub use crate::abi::EXCEPTION_CELL_SIZE;
use crate::abi::{
    ARRAY_INLINE_DATA_OFFSET, EXCEPTION_KINDS_OFFSET, EXCEPTION_LENGTH_OFFSET, EXCEPTION_PAYLOAD_OFFSET,
    EXCEPTION_TAG_OFFSET, MAX_INLINE_DATA_SIZE, OBJECT_DATA_OFFSET, OBJECT_LENGTH_OFFSET, RTT_KIND_ARRAY,
    RTT_KIND_FUNCTION, RTT_KIND_STRUCT, Rtt, STORAGE_32, STORAGE_64, STORAGE_FUNCTION_REFERENCE, STORAGE_I8,
    STORAGE_I16, STORAGE_REFERENCE, STORAGE_V128, STRUCT_INLINE_DATA_OFFSET,
};
use crate::types::{CompositeType, HeapType, StorageType, SubType, ValType, struct_layout};
use core::ffi::c_void;
#[cfg(feature = "libgc")]
pub(super) mod tracing;

/// What the collector traces for as long as the store is alive.
#[derive(Default)]
pub(super) struct StoreRoots {
    pub(super) rtt_pointers: Vec<*const Rtt>,
    pub(super) pending_trap: Option<super::Trap>,
    #[cfg(wasm_suspendable_calls)]
    pub(super) running_calls: super::suspension::RunningCalls,
    #[cfg(feature = "libgc")]
    pub(super) marked_lists: std::rc::Rc<super::marked_values::MarkedLists>,
}

/// The state the collector traces, in a rooted cell where the store has a LibGC heap.
pub(super) enum StoreRoot {
    Standalone(StoreRoots),
    #[cfg(feature = "libgc")]
    Gc {
        data: core::ptr::NonNull<StoreRoots>,
        _root: libgc_api::ForeignCellRoot,
    },
}

impl StoreRoot {
    pub(super) fn new(heap: &Heap) -> Self {
        match heap {
            Heap::Standalone(_) => Self::Standalone(StoreRoots::default()),
            #[cfg(feature = "libgc")]
            Heap::Gc(_) => tracing::StoreRootCell::allocate(heap),
        }
    }
}

impl core::ops::Deref for StoreRoot {
    type Target = StoreRoots;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Standalone(data) => data,
            #[cfg(feature = "libgc")]
            // SAFETY: The root keeps the initialized cell alive.
            Self::Gc { data, .. } => unsafe { data.as_ref() },
        }
    }
}

impl core::ops::DerefMut for StoreRoot {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Self::Standalone(data) => data,
            #[cfg(feature = "libgc")]
            // SAFETY: Only this store mutates its cell, on the thread that owns the heap.
            Self::Gc { data, .. } => unsafe { data.as_mut() },
        }
    }
}

/// The largest data an object can have.
const MAX_OBJECT_DATA_SIZE: u64 = 1 << 31;

unsafe fn read<T: Copy>(cell: *const c_void, offset: usize) -> T {
    unsafe { cell.cast::<u8>().add(offset).cast::<T>().read() }
}

unsafe fn write<T>(cell: *mut u8, offset: usize, value: T) {
    unsafe { cell.add(offset).cast::<T>().write(value) };
}

/// How the collector follows values of `ty` (TRACE_*). Concrete heap types are identities of `types`.
pub fn trace_of(ty: ValType, types: &[SubType]) -> u8 {
    let ValType::Ref(reference) = ty else {
        return TRACE_NONE;
    };
    match reference.heap {
        HeapType::Func | HeapType::NoFunc => TRACE_FUNCTION,
        HeapType::Concrete(identity) => match types.get(identity as usize).map(|ty| &ty.composite) {
            Some(CompositeType::Func(_)) => TRACE_FUNCTION,
            Some(_) => TRACE_REFERENCE,
            None => panic!("concrete heap types are identities of the store"),
        },
        _ => TRACE_REFERENCE,
    }
}

pub fn storage_kind(storage: StorageType, types: &[SubType]) -> u8 {
    match storage {
        StorageType::I8 => STORAGE_I8,
        StorageType::I16 => STORAGE_I16,
        StorageType::Val(ValType::V128) => STORAGE_V128,
        StorageType::Val(ValType::I32 | ValType::F32) => STORAGE_32,
        StorageType::Val(value) => match trace_of(value, types) {
            TRACE_REFERENCE => STORAGE_REFERENCE,
            TRACE_FUNCTION => STORAGE_FUNCTION_REFERENCE,
            _ => STORAGE_64,
        },
    }
}

fn leak<T>(values: Vec<T>) -> *const T {
    Box::leak(values.into_boxed_slice()).as_ptr()
}

/// The Rtt of a cell that holds one.
fn rtt_of_cell(cell: *mut u8) -> *mut Rtt {
    cell.wrapping_add(CELL_HEADER_SIZE).cast()
}

/// Allocate the runtime type of the store type `identity`, whose supertypes have runtime types already.
pub fn allocate_rtt(store: &Store, identity: u32) -> *const Rtt {
    let sub_type = &store.types[identity as usize];
    let mut display = match sub_type.supertypes.first() {
        Some(&supertype) => {
            let parent = store.rtt(supertype);
            unsafe { ak::slice_from_raw_parts(parent.display, parent.depth as usize + 1) }.to_vec()
        }
        None => Vec::new(),
    };
    display.push(identity);
    let (kind, field_kinds, field_offsets, size) = match &sub_type.composite {
        CompositeType::Func(_) => (RTT_KIND_FUNCTION, Vec::new(), Vec::new(), 0),
        CompositeType::Struct(fields) => {
            let kinds: Vec<u8> = fields
                .iter()
                .map(|field| storage_kind(field.storage, &store.types))
                .collect();
            let (offsets, size) = struct_layout(fields);
            (RTT_KIND_STRUCT, kinds, offsets, size)
        }
        CompositeType::Array(element) => {
            let kind = storage_kind(element.storage, &store.types);
            let size = element.storage.object_field_size();
            (RTT_KIND_ARRAY, vec![kind], Vec::new(), size)
        }
    };
    let depth = display.len() as u32 - 1;
    let field_count = field_offsets.len() as u32;
    let kind_count = field_kinds.len();
    let cell = store.heap.allocate_cell(CellType::Rtt);
    let rtt = rtt_of_cell(cell);
    unsafe {
        rtt.write(Rtt {
            kind,
            depth,
            display: leak(display),
            field_offsets: leak(field_offsets),
            field_kinds: leak(field_kinds),
            size,
            field_count: kind_count as u32,
        });
        // The count of offsets and kinds differs for arrays, which have one kind and no offsets.
        debug_assert!(field_count as usize <= kind_count);
    }
    rtt
}

/// Allocate a zeroed object of the type `rtt` with `data_size` bytes of data and, for an array, `length` elements.
/// Returns zero if the data is too large, or if there is no memory for it.
///
/// # Safety
///
/// `rtt` must be the runtime type of a struct or array type of the heap's store.
pub unsafe fn allocate_object(heap: &Heap, rtt: *const Rtt, data_size: u64, length: u64) -> u64 {
    if data_size > MAX_OBJECT_DATA_SIZE {
        return 0;
    }
    let is_array = unsafe { (*rtt).kind } == RTT_KIND_ARRAY;
    let inline_data_offset = if is_array {
        ARRAY_INLINE_DATA_OFFSET
    } else {
        STRUCT_INLINE_DATA_OFFSET
    };
    let (cell, data) = if data_size as usize <= MAX_INLINE_DATA_SIZE {
        let class = object_size_class(inline_data_offset + data_size as usize);
        let cell = heap.allocate_cell(CellType::Object(class));
        (cell, unsafe { cell.add(inline_data_offset) })
    } else {
        // The data lives outside the heap, after a word that holds the number of words after it. It counts towards
        // the next collection before the cell is allocated, which may collect.
        let words = data_size.div_ceil(8) as usize;
        let mut block = Vec::new();
        if block.try_reserve_exact(words + 1).is_err() {
            return 0;
        }
        block.resize(words + 1, 0u64);
        heap.did_allocate_external_memory((words + 1) * 8);
        let block = Box::leak(block.into_boxed_slice());
        block[0] = words as u64;
        let data = unsafe { block.as_mut_ptr().add(1) }.cast::<u8>();
        let cell = heap.allocate_cell(CellType::Object(object_size_class(inline_data_offset)));
        (cell, data)
    };
    unsafe {
        write(cell, 0, rtt as u64);
        write(cell, OBJECT_DATA_OFFSET, data as u64);
        if is_array {
            write(cell, OBJECT_LENGTH_OFFSET, length);
        }
    }
    cell as u64
}

/// The number of elements of an array.
///
/// # Safety
///
/// `array` must be a live array reference.
pub unsafe fn array_length(array: u64) -> u32 {
    unsafe { read::<u64>(array as *const c_void, OBJECT_LENGTH_OFFSET) as u32 }
}

/// The address and storage kind of the element at `index` of an array of numbers (whose elements are neither
/// references nor v128s).
unsafe fn numeric_array_element(array: u64, index: u32) -> (*mut u8, u8) {
    unsafe {
        let cell = array as *const c_void;
        let rtt = &*read::<*const Rtt>(cell, 0);
        assert_eq!(rtt.kind, RTT_KIND_ARRAY, "the object is an array");
        let kind = *rtt.field_kinds;
        assert!(
            matches!(kind, STORAGE_I8 | STORAGE_I16 | STORAGE_32 | STORAGE_64),
            "the array's elements are numbers"
        );
        assert!(index < array_length(array), "the index is in bounds");
        let data: *mut u8 = read(cell, OBJECT_DATA_OFFSET);
        (data.add(index as usize * rtt.size as usize), kind)
    }
}

/// The bits of the element at `index` of an array of numbers, with packed elements zero-extended.
///
/// # Safety
///
/// `array` must be a live array reference.
pub unsafe fn array_element(array: u64, index: u32) -> u64 {
    unsafe {
        let (address, kind) = numeric_array_element(array, index);
        read_number(address, kind)
    }
}

/// Set the element at `index` of an array of numbers to `bits`, which packed elements wrap.
///
/// # Safety
///
/// `array` must be a live array reference.
pub unsafe fn set_array_element(array: u64, index: u32, bits: u64) {
    unsafe {
        let (address, kind) = numeric_array_element(array, index);
        write_number(address, kind, bits);
    }
}

/// The bits of the number of storage `kind` (neither a reference nor a v128) at `address`, zero-extended.
unsafe fn read_number(address: *const u8, kind: u8) -> u64 {
    unsafe {
        match kind {
            STORAGE_I8 => u64::from(address.read()),
            STORAGE_I16 => u64::from(address.cast::<u16>().read()),
            STORAGE_32 => u64::from(address.cast::<u32>().read()),
            _ => address.cast::<u64>().read(),
        }
    }
}

/// Store the low bits of `bits` that a field or element of storage `kind` (not a v128) holds at `address`.
unsafe fn write_number(address: *mut u8, kind: u8, bits: u64) {
    unsafe {
        match kind {
            STORAGE_I8 => address.write(bits as u8),
            STORAGE_I16 => address.cast::<u16>().write(bits as u16),
            STORAGE_32 => address.cast::<u32>().write(bits as u32),
            _ => address.cast::<u64>().write(bits),
        }
    }
}

/// An exception: a tag and the values thrown with it, in operand stack order (the last value in the lowest slot).
pub struct Exception {
    pub tag: TagAddress,
    pub payload: &'static [u64],
}

/// Allocate an exception with the tag `tag` and the slots of `payload`, which the collector follows as `traces` says
/// (TRACE_*).
pub fn allocate_exception(heap: &Heap, tag: TagAddress, payload: &[u64], traces: &[u8]) -> u64 {
    let cell = heap.allocate_cell(CellType::Exception);
    // SAFETY: The cell was just allocated.
    unsafe { fill_exception(cell, tag, payload, traces) };
    cell as u64
}

/// Make a cell for an exception that comes later (see fill_exception()).
pub(super) fn allocate_unfilled_exception(heap: &Heap) -> u64 {
    heap.allocate_cell(CellType::Exception) as u64
}

/// # Safety
///
/// `exception` must be a live exception reference.
pub(super) unsafe fn is_filled_exception(exception: u64) -> bool {
    unsafe { read::<u64>(exception as *const c_void, EXCEPTION_TAG_OFFSET) != 0 }
}

/// # Safety
///
/// `cell` must be the cell of an exception that has neither a tag nor a payload yet.
pub(super) unsafe fn fill_exception(cell: *mut u8, tag: TagAddress, payload: &[u64], traces: &[u8]) {
    unsafe {
        write(cell, EXCEPTION_TAG_OFFSET, tag.as_ptr() as u64);
        write(cell, EXCEPTION_PAYLOAD_OFFSET, leak(payload.to_vec()) as u64);
        write(cell, EXCEPTION_LENGTH_OFFSET, payload.len() as u64);
        write(cell, EXCEPTION_KINDS_OFFSET, leak(traces.to_vec()) as u64);
    }
}

/// The exception an exception reference refers to.
pub fn exception(reference: u64) -> Exception {
    let cell = reference as *const c_void;
    unsafe {
        let tag: u64 = read(cell, EXCEPTION_TAG_OFFSET);
        let payload: *const u64 = read(cell, EXCEPTION_PAYLOAD_OFFSET);
        let length: u64 = read(cell, EXCEPTION_LENGTH_OFFSET);
        Exception {
            tag: TagAddress::from_ptr(tag as *const super::TagInstance),
            payload: if length == 0 {
                &[]
            } else {
                ak::slice_from_raw_parts(payload, length as usize)
            },
        }
    }
}

/// The elements of an array.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrayElements<'a> {
    /// Numbers and vectors, as they are in memory: one after the other, in little-endian byte order.
    Numbers(&'a [u8]),
    References(&'a [u64]),
}

impl Store {
    pub fn rtt(&self, identity: u32) -> &Rtt {
        unsafe { &*self.roots.rtt_pointers[identity as usize] }
    }

    /// The identity of the type of a struct or an array.
    pub fn type_of_object(&self, object: u64) -> u32 {
        // SAFETY: The reference is that of a live object. The display of its type ends with the type itself.
        unsafe {
            let rtt = &*read::<*const Rtt>(object as *const c_void, 0);
            *rtt.display.add(rtt.depth as usize)
        }
    }

    /// The type of a struct or an array.
    pub fn composite_type_of_object(&self, object: u64) -> &CompositeType {
        &self.types[self.type_of_object(object) as usize].composite
    }

    /// The fields of a struct with their types. Packed ones are zero-extended.
    pub fn fields_of_struct(&self, object: u64) -> impl ExactSizeIterator<Item = (Value, ValType)> {
        let CompositeType::Struct(fields) = self.composite_type_of_object(object) else {
            panic!("the object is a struct");
        };
        let rtt = self.rtt(self.type_of_object(object));
        fields.iter().enumerate().map(move |(index, field)| {
            let ty = field.storage.unpacked();
            // SAFETY: The struct is live, and has the fields of its type.
            let value = unsafe {
                let data: *const u8 = read(object as *const c_void, OBJECT_DATA_OFFSET);
                load_field(
                    data.add(*rtt.field_offsets.add(index) as usize),
                    *rtt.field_kinds.add(index),
                    ty,
                )
            };
            (value, ty)
        })
    }

    pub fn length_of_array(&self, array: u64) -> u32 {
        let rtt = self.rtt(self.type_of_object(array));
        assert_eq!(rtt.kind, RTT_KIND_ARRAY, "the object is an array");
        // SAFETY: The array is live.
        unsafe { array_length(array) }
    }

    pub fn elements_of_array(&self, array: u64) -> ArrayElements<'_> {
        let rtt = self.rtt(self.type_of_object(array));
        let length = self.length_of_array(array) as usize;
        // SAFETY: The array is live, and has as many elements of the kind of its type as its length says.
        unsafe {
            let data: *const u8 = read(array as *const c_void, OBJECT_DATA_OFFSET);
            match *rtt.field_kinds {
                STORAGE_REFERENCE | STORAGE_FUNCTION_REFERENCE => {
                    ArrayElements::References(ak::slice_from_raw_parts(data.cast(), length))
                }
                _ => ArrayElements::Numbers(ak::slice_from_raw_parts(data, length * rtt.size as usize)),
            }
        }
    }

    /// Sets all elements of an array. Returns false if the array has another number of elements, or elements of another
    /// kind.
    #[must_use]
    pub(super) fn set_elements_of_array(&mut self, array: u64, elements: ArrayElements<'_>) -> bool {
        let fits = match (self.elements_of_array(array), elements) {
            (ArrayElements::Numbers(old), ArrayElements::Numbers(new)) => old.len() == new.len(),
            (ArrayElements::References(old), ArrayElements::References(new)) => old.len() == new.len(),
            _ => false,
        };
        if !fits {
            return false;
        }
        // SAFETY: The array is live, and has room for exactly these elements.
        unsafe {
            let data: *mut u8 = read(array as *const c_void, OBJECT_DATA_OFFSET);
            match elements {
                ArrayElements::Numbers(bytes) => data.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len()),
                ArrayElements::References(references) => data
                    .cast::<u64>()
                    .copy_from_nonoverlapping(references.as_ptr(), references.len()),
            }
        }
        true
    }

    /// Allocate a zeroed object of `data_size` bytes whose type is `rtt`, or return zero if it is too large.
    ///
    /// # Safety
    ///
    /// `rtt` must be the runtime type of a struct or array type of the store.
    pub unsafe fn allocate_object(&mut self, rtt: *const Rtt, data_size: u64, length: u64) -> u64 {
        self.libgc_on_thread_stack(|| unsafe { allocate_object(&self.heap, rtt, data_size, length) })
    }

    /// Allocate a struct of the type `identity` with the given field values, or return zero if there is no memory
    /// for it.
    pub fn allocate_struct(&mut self, identity: u32, fields: &[Value]) -> u64 {
        let rtt: *const Rtt = self.rtt(identity);
        let size = u64::from(unsafe { (*rtt).size });
        let object = unsafe { self.allocate_object(rtt, size, 0) };
        if object == 0 {
            return 0;
        }
        unsafe { set_fields(object, &*rtt, fields) };
        object
    }

    /// Allocate an array of the type `identity` with `values` as its elements, or return zero if it is too large.
    pub fn allocate_array(&mut self, identity: u32, values: &[Value]) -> u64 {
        let rtt: *const Rtt = self.rtt(identity);
        let (element_size, kind) = unsafe { (u64::from((*rtt).size), *(*rtt).field_kinds) };
        let object = unsafe { self.allocate_object(rtt, values.len() as u64 * element_size, values.len() as u64) };
        if object == 0 {
            return 0;
        }
        let data = unsafe { read::<*mut u8>(object as *const c_void, OBJECT_DATA_OFFSET) };
        for (index, value) in values.iter().enumerate() {
            unsafe { store_field(data.add(index * element_size as usize), kind, *value) };
        }
        object
    }

    /// Allocate an array of the type `identity` with `length` elements of `value`, or return zero if it is too large
    /// or there is no memory for it.
    pub fn allocate_filled_array(&mut self, identity: u32, value: Value, length: u32) -> u64 {
        let rtt: *const Rtt = self.rtt(identity);
        let (element_size, kind) = unsafe { (u64::from((*rtt).size), *(*rtt).field_kinds) };
        let object = unsafe { self.allocate_object(rtt, u64::from(length) * element_size, u64::from(length)) };
        if object == 0 {
            return 0;
        }
        let data = unsafe { read::<*mut u8>(object as *const c_void, OBJECT_DATA_OFFSET) };
        for index in 0..length as usize {
            unsafe { store_field(data.add(index * element_size as usize), kind, value) };
        }
        object
    }

    /// Make an exception with `tag` and the values of `payload` (in operand stack order), and return its reference.
    pub fn allocate_exception(&mut self, tag: TagAddress, payload: &[u64]) -> u64 {
        let traces = self.traces_of_payload(tag);
        // NB: The collector follows the payload and frees it as long as the tag's parameters say it is.
        assert_eq!(
            payload.len(),
            traces.len(),
            "an exception's payload has the slots of its tag's parameters"
        );
        self.libgc_on_thread_stack(|| allocate_exception(&self.heap, tag, payload, &traces))
    }

    /// How the collector follows each slot of the payload of an exception with `tag` (TRACE_*).
    pub(super) fn traces_of_payload(&self, tag: TagAddress) -> Vec<u8> {
        let params = &self.tag(tag).ty.params;
        let mut traces = Vec::with_capacity(params.len());
        // The slots are in operand stack order, the last parameter first.
        for &param in params.iter().rev() {
            traces.push(trace_of(param, &self.types));
            traces.extend(std::iter::repeat_n(TRACE_NONE, param.slot_count() as usize - 1));
        }
        traces
    }

    /// The exception an exception reference refers to.
    pub fn exception(&self, reference: u64) -> Exception {
        exception(reference)
    }
}

/// Sets the first fields of a struct whose type is `rtt`.
///
/// # Safety
///
/// `object` must be a live struct reference of the type, which has a field for each of the values.
pub(super) unsafe fn set_fields(object: u64, rtt: &Rtt, values: &[Value]) {
    unsafe {
        let data: *mut u8 = read(object as *const c_void, OBJECT_DATA_OFFSET);
        for (index, &value) in values.iter().enumerate() {
            let offset = *rtt.field_offsets.add(index);
            store_field(data.add(offset as usize), *rtt.field_kinds.add(index), value);
        }
    }
}

/// The value of a field at `address` of storage `kind`, whose type is `ty` once it is read.
unsafe fn load_field(address: *const u8, kind: u8, ty: ValType) -> Value {
    let slots = unsafe {
        if kind == STORAGE_V128 {
            address.cast::<[u64; 2]>().read()
        } else {
            [read_number(address, kind), 0]
        }
    };
    Value::from_slots(ty, &slots)
}

unsafe fn store_field(address: *mut u8, kind: u8, value: Value) {
    let (slots, _) = value.to_slots();
    unsafe {
        if kind == STORAGE_V128 {
            address.cast::<u64>().write(slots[0]);
            address.cast::<u64>().add(1).write(slots[1]);
        } else {
            write_number(address, kind, slots[0]);
        }
    }
}

/// The i31 reference of a value.
pub fn i31_reference(value: i32) -> u64 {
    (u64::from(value as u32 & 0x7fff_ffff) << 1) | 1
}
