/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::mem::offset_of;

use libgc_api::Trace;
use libsnapshot_rust::{Loader, Refusal, Snapshot};

use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::member::RecordedCell;
use crate::layout::object::{Object, TypedArrayBase, ViewWindow};
use crate::runtime::array_buffer::{ArrayBuffer, Order, array_buffer_byte_length};
use crate::runtime::byte_length::ByteLength;
use crate::runtime::object::MayInterfereWithIndexedPropertyAccess;
use crate::runtime::realm::Realm;
use crate::snapshot::RealmLoader;

#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "DataView", after = DataView::check_loaded)]
pub struct DataView {
    base: Object,
    #[gc(untraced)]
    #[snapshot("window")]
    window: ViewWindow,
    #[snapshot("[[ViewedArrayBuffer]]")]
    viewed_array_buffer: RecordedCell<Gc<ArrayBuffer>>,
}

define_cell!(DataView, Object, extends: [Object]);

// NB: Compiled code reads the window of a DataView where it reads that of a typed array.
const _: () = assert!(offset_of!(DataView, window) == offset_of!(TypedArrayBase, window));

impl DataView {
    fn check_loaded(&self, loader: &mut Loader<'_>) -> Result<(), Refusal> {
        let buffer = self.viewed_array_buffer();
        self.window.check_loaded(&buffer, self.byte_length(), 1)?;
        self.update_cached_data_offset(RealmLoader::of(loader).vm);
        Ok(())
    }

    pub fn new(
        vm: &Vm,
        realm: Gc<Realm>,
        viewed_buffer: Gc<ArrayBuffer>,
        byte_length: ByteLength,
        byte_offset: usize,
        prototype: Gc<Object>,
    ) -> DataView {
        DataView {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(prototype),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            window: ViewWindow::new(byte_length, byte_offset),
            viewed_array_buffer: RecordedCell::new(viewed_buffer),
        }
    }

    pub fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        viewed_buffer: Gc<ArrayBuffer>,
        byte_length: ByteLength,
        byte_offset: usize,
    ) -> Gc<DataView> {
        let prototype = realm.intrinsics().data_view_prototype(vm);
        let data_view = realm.create_object(vm, |_| {
            DataView::new(vm, realm, viewed_buffer, byte_length, byte_offset, prototype)
        });
        data_view.update_cached_data_offset(vm);
        data_view
    }

    pub fn viewed_array_buffer(&self) -> Gc<ArrayBuffer> {
        self.viewed_array_buffer.get()
    }

    pub fn byte_length(&self) -> ByteLength {
        self.window.length()
    }

    pub fn window(&self) -> &ViewWindow {
        &self.window
    }

    pub fn byte_offset(&self) -> usize {
        self.window.byte_offset.get()
    }

    /// Caches the offset of the view's data in the cage where its buffer can say where that is. The code that makes a
    /// DataView calls this once all its slots are set.
    pub fn update_cached_data_offset(&self, vm: &Vm) {
        self.window
            .update_cached_data_offset(vm, self.as_gc(), Some(self.viewed_array_buffer()));
    }
}

// 25.3.1.1 DataView With Buffer Witness Records, https://tc39.es/ecma262/#sec-dataview-with-buffer-witness-records
#[derive(Clone, Copy, Debug)]
pub struct DataViewWithBufferWitness {
    pub object: Gc<DataView>,                  // [[Object]]
    pub cached_buffer_byte_length: ByteLength, // [[CachedBufferByteLength]]
}

// 25.3.1.2 MakeDataViewWithBufferWitnessRecord ( obj, order ), https://tc39.es/ecma262/#sec-makedataviewwithbufferwitnessrecord
pub fn make_data_view_with_buffer_witness_record(data_view: Gc<DataView>, order: Order) -> DataViewWithBufferWitness {
    // 1. Let buffer be obj.[[ViewedArrayBuffer]].
    let buffer = data_view.viewed_array_buffer();

    // 2. If IsDetachedBuffer(buffer) is true, then
    let byte_length = if buffer.is_detached() {
        // a. Let byteLength be detached.
        ByteLength::detached()
    }
    // 3. Else,
    else {
        // a. Let byteLength be ArrayBufferByteLength(buffer, order).
        ByteLength::Length(array_buffer_byte_length(&buffer, order))
    };

    // 4. Return the DataView With Buffer Witness Record { [[Object]]: obj, [[CachedBufferByteLength]]: byteLength }.
    DataViewWithBufferWitness {
        object: data_view,
        cached_buffer_byte_length: byte_length,
    }
}

// 25.3.1.3 GetViewByteLength ( viewRecord ), https://tc39.es/ecma262/#sec-getviewbytelength
pub fn get_view_byte_length(view_record: &DataViewWithBufferWitness) -> usize {
    // 1. Assert: IsViewOutOfBounds(viewRecord) is false.
    assert!(!is_view_out_of_bounds(view_record));

    // 2. Let view be viewRecord.[[Object]].
    let view = view_record.object;

    // 3. If view.[[ByteLength]] is not auto, return view.[[ByteLength]].
    if !view.byte_length().is_auto() {
        return view.byte_length().length();
    }

    // 4. Assert: IsFixedLengthArrayBuffer(view.[[ViewedArrayBuffer]]) is false.
    assert!(!view.viewed_array_buffer().is_fixed_length());

    // 5. Let byteOffset be view.[[ByteOffset]].
    let byte_offset = view.byte_offset();

    // 6. Let byteLength be viewRecord.[[CachedBufferByteLength]].
    let byte_length = view_record.cached_buffer_byte_length;

    // 7. Assert: byteLength is not detached.
    assert!(!byte_length.is_detached());

    // 8. Return byteLength - byteOffset.
    byte_length.length() - byte_offset
}

// 25.3.1.4 IsViewOutOfBounds ( viewRecord ), https://tc39.es/ecma262/#sec-isviewoutofbounds
pub fn is_view_out_of_bounds(view_record: &DataViewWithBufferWitness) -> bool {
    // 1. Let view be viewRecord.[[Object]].
    let view = view_record.object;

    // 2. Let bufferByteLength be viewRecord.[[CachedBufferByteLength]].
    let buffer_byte_length = view_record.cached_buffer_byte_length;

    // 3. Assert: IsDetachedBuffer(view.[[ViewedArrayBuffer]]) is true if and only if bufferByteLength is detached.
    assert!(view.viewed_array_buffer().is_detached() == buffer_byte_length.is_detached());

    // 4. If bufferByteLength is detached, return true.
    if buffer_byte_length.is_detached() {
        return true;
    }

    // 5. Let byteOffsetStart be view.[[ByteOffset]].
    let byte_offset_start = view.byte_offset();

    // 6. If view.[[ByteLength]] is auto, then
    let byte_offset_end = if view.byte_length().is_auto() {
        // a. Let byteOffsetEnd be bufferByteLength.
        buffer_byte_length.length()
    }
    // 7. Else,
    else {
        // a. Let byteOffsetEnd be byteOffsetStart + view.[[ByteLength]].
        byte_offset_start + view.byte_length().length()
    };

    // 8. If byteOffsetStart > bufferByteLength or byteOffsetEnd > bufferByteLength, return true.
    if byte_offset_start > buffer_byte_length.length() || byte_offset_end > buffer_byte_length.length() {
        return true;
    }

    // 9. NOTE: 0-length DataViews are not considered out-of-bounds.
    // 10. Return false.
    false
}
