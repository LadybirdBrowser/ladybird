/*
 * Copyright (c) 2024, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Drag data store, https://html.spec.whatwg.org/multipage/dnd.html#drag-data-store

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::marker::PhantomData;
use core::ptr::NonNull;
use std::rc::Rc;

use ak::{Span, Utf16FlyString, Utf16String};
use libcompositing_rust::display_list::commands::CompositorContextId;
use libcompositing_rust::ipc_types::compositor_web_content_server::messages::{ReleaseSnapshot, ShowDragImage};
use libgfx_rust::{FloatPoint, FloatSize, IntPoint};
use libjs_rust::api::{Gc, Realm, Utf16View, Vm};

use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Inherits, Ref, allocate};
use crate::bindings::lent_string::{LentUtf16FlyString, LentUtf16String};
use crate::compositor_connection::CompositorConnection;
use crate::entries_api::file_system_entry::AnyFileSystemEntry;
use crate::entries_api::file_system_file_entry::FileSystemFileEntry;
use crate::file_api::blob::{BlobPropertyBag, EndingType};
use crate::file_api::file::{File, FilePropertyBag};

unsafe extern "C" {
    fn web_drag_data_store_delete_byte_buffer(owner: NonNull<NativeByteBuffer>);
    fn web_drag_data_store_encode_file_data(bytes: Span<'_, u8>, result: &mut Base64Result);
    /// The image that a script sets the element as. Answers false if the element has no rendering.
    fn web_drag_data_store_generate_drag_image(element: NonNull<c_void>, image: &mut NativeDragImage) -> bool;
    /// The drag data store default feedback for a drag of the element that started at the point, in the coordinates of
    /// the viewport. Answers false if the element has no rendering.
    fn web_drag_data_store_generate_default_feedback(
        element: *mut c_void,
        drag_origin_x: f64,
        drag_origin_y: f64,
        image: &mut NativeDragImage,
    ) -> bool;
    fn web_drag_data_store_compositor_context(
        document: *mut c_void,
        context_id: &mut u64,
        device_pixels_per_css_pixel: &mut f64,
    ) -> bool;
}

#[repr(C)]
struct NativeByteBuffer {
    _opaque: [u8; 0],
}

#[repr(C)]
pub(super) struct Base64Result {
    _opaque: [u8; 0],
}

#[repr(C)]
pub(super) struct NativeFileBytes {
    owner: NonNull<NativeByteBuffer>,
    data: *const u8,
    length: usize,
}

impl NativeFileBytes {
    pub(super) fn as_slice(&self) -> &[u8] {
        // SAFETY: The native owner keeps the bytes alive and unchanged until it is deleted.
        unsafe { ak::slice_from_raw_parts(self.data, self.length) }
    }
}

impl Drop for NativeFileBytes {
    fn drop(&mut self) {
        // SAFETY: C++ transfers ownership of the buffer to this value.
        unsafe { web_drag_data_store_delete_byte_buffer(self.owner) };
    }
}

/// An image that the compositor keeps, as HTML/DragDataStore.cpp hands it over, with a reference to the connection it is
/// kept over, or null for an image that shows nothing. The size and the hot spot are in CSS pixels.
#[repr(C)]
struct NativeDragImage {
    connection: *mut c_void,
    snapshot_token: u64,
    width: f64,
    height: f64,
    hot_spot_x: f64,
    hot_spot_y: f64,
}

/// An image that shows what is being dragged, which the compositor keeps and shows until this is dropped.
pub(super) struct DragImage {
    /// None for an image that shows nothing.
    snapshot: Option<Snapshot>,
    size: (f64, f64),
    /// The point in the image that goes under the cursor, in CSS pixels from its left and top sides.
    hot_spot: (f64, f64),
}

struct Snapshot {
    connection: CompositorConnection,
    token: u64,
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        self.connection.post(ReleaseSnapshot { token: self.token });
        // SAFETY: The value owns a reference to the connection, which it does not use after this.
        unsafe { self.connection.release() };
    }
}

impl DragImage {
    fn generate(generate: impl FnOnce(&mut NativeDragImage) -> bool) -> Option<Self> {
        let mut image = NativeDragImage {
            connection: core::ptr::null_mut(),
            snapshot_token: 0,
            width: 0.0,
            height: 0.0,
            hot_spot_x: 0.0,
            hot_spot_y: 0.0,
        };
        generate(&mut image).then(|| Self {
            snapshot: NonNull::new(image.connection).map(|connection| Snapshot {
                // SAFETY: LibWeb hands over a reference to the connection, which the snapshot keeps.
                connection: unsafe { CompositorConnection::lent(connection) },
                token: image.snapshot_token,
            }),
            size: (image.width, image.height),
            hot_spot: (image.hot_spot_x, image.hot_spot_y),
        })
    }

    pub(super) fn of_element(element: CppInterface, hot_spot: IntPoint) -> Option<Self> {
        // SAFETY: The element is live.
        let image =
            Self::generate(|image| unsafe { web_drag_data_store_generate_drag_image(element.cell_ptr(), image) })?;
        Some(Self {
            hot_spot: (f64::from(hot_spot.x), f64::from(hot_spot.y)),
            ..image
        })
    }

    pub(super) fn default_feedback_of(element: DomNode, drag_origin: (f64, f64)) -> Option<Self> {
        // SAFETY: The element is live.
        Self::generate(|image| unsafe {
            web_drag_data_store_generate_default_feedback(element.as_ptr(), drag_origin.0, drag_origin.1, image)
        })
    }

    /// Has the compositor show the image over the page of the document, with the hot spot at the position in its
    /// viewport that the input event with the ID moved the pointer to.
    pub(super) fn show(&self, document: DomNode, position: (f64, f64), input_event_id: u64) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let (mut context_id, mut device_pixels_per_css_pixel) = (0, 0.0);
        // SAFETY: The document is live.
        if !unsafe {
            web_drag_data_store_compositor_context(document.as_ptr(), &mut context_id, &mut device_pixels_per_css_pixel)
        } {
            return;
        }
        let in_device_pixels = |length: f64| (length * device_pixels_per_css_pixel) as f32;
        let point = |(x, y)| FloatPoint {
            x: in_device_pixels(x),
            y: in_device_pixels(y),
        };
        snapshot.connection.post(ShowDragImage {
            context_id: CompositorContextId(context_id),
            snapshot_token: snapshot.token,
            size: FloatSize {
                width: in_device_pixels(self.size.0),
                height: in_device_pixels(self.size.1),
            },
            hot_spot: point(self.hot_spot),
            position: point(position),
            input_event_id,
        });
    }
}

pub(super) enum FileBytes {
    Rust(Vec<u8>),
    Native(NativeFileBytes),
}

impl FileBytes {
    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Rust(data) => data,
            Self::Native(data) => data.as_slice(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum Mode {
    ReadWrite,
    #[allow(dead_code, reason = "Native drag and paste events set this mode through the C++ ABI")]
    ReadOnly,
    Protected,
}

// https://html.spec.whatwg.org/multipage/dnd.html#the-drag-data-item-kind
enum DragDataStoreItemData {
    Text(Utf16String),
    File {
        data: FileBytes,
        name: Utf16String,
        last_modified: i64,
    },
}

struct DragDataStoreItem {
    // https://html.spec.whatwg.org/multipage/dnd.html#the-drag-data-item-type-string
    type_string: Utf16FlyString,
    data: DragDataStoreItemData,
}

impl DragDataStoreItem {
    fn is_file(&self) -> bool {
        matches!(self.data, DragDataStoreItemData::File { .. })
    }

    fn text(&self) -> Utf16String {
        match &self.data {
            DragDataStoreItemData::Text(data) => data.clone(),
            DragDataStoreItemData::File { .. } => Utf16String::default(),
        }
    }
}

/// https://html.spec.whatwg.org/multipage/dnd.html#drag-data-store
pub(crate) struct DragDataStore {
    // https://html.spec.whatwg.org/multipage/dnd.html#drag-data-store-item-list
    item_list: RefCell<Vec<DragDataStoreItem>>,
    // https://html.spec.whatwg.org/multipage/dnd.html#drag-data-store-mode
    mode: Cell<Mode>,
    // https://html.spec.whatwg.org/multipage/dnd.html#drag-data-store-allowed-effects-state
    allowed_effects_state: RefCell<Utf16FlyString>,
    // https://html.spec.whatwg.org/multipage/dnd.html#drag-data-store-bitmap
    // https://html.spec.whatwg.org/multipage/dnd.html#drag-data-store-hot-spot-coordinate
    // NB: The image holds the hot spot coordinate, which setDragImage() sets along with it.
    bitmap: RefCell<Option<DragImage>>,
    // https://html.spec.whatwg.org/multipage/dnd.html#drag-data-store-default-feedback
    default_feedback: RefCell<Option<DragImage>>,
    /// Whether the document that shows the feedback is gone, after which the store takes no bitmap.
    is_feedback_dropped: Cell<bool>,
}

impl DragDataStore {
    pub(super) fn create() -> Rc<Self> {
        Rc::new(Self {
            item_list: RefCell::default(),
            mode: Cell::new(Mode::Protected),
            allowed_effects_state: RefCell::new(Utf16FlyString::from_utf8("uninitialized")),
            bitmap: RefCell::default(),
            default_feedback: RefCell::default(),
            is_feedback_dropped: Cell::new(false),
        })
    }

    pub(super) fn mode(&self) -> Mode {
        self.mode.get()
    }

    pub(super) fn set_mode(&self, mode: Mode) {
        self.mode.set(mode);
    }

    pub(super) fn allowed_effects_state(&self) -> Utf16FlyString {
        self.allowed_effects_state.borrow().clone()
    }

    pub(super) fn set_allowed_effects_state(&self, state: Utf16FlyString) {
        *self.allowed_effects_state.borrow_mut() = state;
    }

    pub(super) fn set_bitmap(&self, bitmap: Option<DragImage>) {
        if !self.is_feedback_dropped.get() {
            *self.bitmap.borrow_mut() = bitmap;
        }
    }

    pub(super) fn drop_feedback(&self) {
        self.is_feedback_dropped.set(true);
        self.bitmap.take();
        self.default_feedback.take();
    }

    pub(super) fn set_default_feedback(&self, image: Option<DragImage>) {
        *self.default_feedback.borrow_mut() = image;
    }

    /// Shows the feedback of the drag-and-drop operation, if any: the drag data store bitmap, or else the drag data
    /// store default feedback.
    pub(super) fn show_feedback(&self, document: DomNode, position: (f64, f64), input_event_id: u64) {
        if let Some(image) = self
            .bitmap
            .borrow()
            .as_ref()
            .or(self.default_feedback.borrow().as_ref())
        {
            image.show(document, position, input_event_id);
        }
    }

    pub(super) fn len(&self) -> usize {
        self.item_list.borrow().len()
    }

    pub(super) fn item(&self, index: usize) -> (bool, Utf16FlyString, Utf16String) {
        let items = self.item_list.borrow();
        let item = &items[index];
        (item.is_file(), item.type_string.clone(), item.text())
    }

    pub(super) fn add_text(&self, type_string: Utf16FlyString, data: Utf16String) {
        self.item_list.borrow_mut().push(DragDataStoreItem {
            type_string,
            data: DragDataStoreItemData::Text(data),
        });
    }

    pub(super) fn add_file_data(
        &self,
        type_string: Utf16FlyString,
        data: FileBytes,
        name: Utf16String,
        last_modified: Option<i64>,
    ) {
        self.item_list.borrow_mut().push(DragDataStoreItem {
            type_string,
            data: DragDataStoreItemData::File {
                data,
                name,
                last_modified: last_modified.unwrap_or_else(File::default_last_modified),
            },
        });
    }

    pub(super) fn add_file(&self, file: Ref<File>) {
        let blob = file.parent();
        let type_string = Utf16FlyString::from_utf16_string(&blob.type_string().to_ascii_lowercase());
        self.add_file_data(
            type_string,
            FileBytes::Rust(blob.raw_bytes().to_vec()),
            file.name_string().clone(),
            Some(file.last_modified_value()),
        );
    }

    pub(super) fn remove_item(&self, index: usize) {
        self.item_list.borrow_mut().remove(index);
    }

    pub(super) fn create_file(&self, vm: &Vm, index: usize) -> Ref<File> {
        let file = {
            let items = self.item_list.borrow();
            let item = &items[index];
            let DragDataStoreItemData::File {
                data,
                name,
                last_modified,
            } = &item.data
            else {
                unreachable!("the item is a file");
            };
            let options = FilePropertyBag {
                parent: BlobPropertyBag {
                    endings: EndingType::Transparent,
                    r#type: Utf16String::from(&item.type_string),
                },
                last_modified: Some(*last_modified),
            };
            File::create(data.as_slice().to_vec(), name.clone(), &options)
        };
        allocate(vm, |_| file)
    }

    pub(super) fn create_file_entry(&self, vm: &Vm, index: usize, realm: Gc<Realm>) -> AnyFileSystemEntry {
        let file = self.create_file(vm, index);
        AnyFileSystemEntry::FileSystemFileEntry(FileSystemFileEntry::create(vm, realm, file))
    }

    pub(super) fn has_text_item(&self) -> bool {
        self.item_list
            .borrow()
            .iter()
            .any(|item| !item.is_file() && Utf16View::of_fly_string(&item.type_string) == "text/plain")
    }
}

#[repr(transparent)]
pub(super) struct OwnedDragDataStore(NonNull<DragDataStore>);

#[repr(transparent)]
pub struct LentDragDataStore<'a>(NonNull<DragDataStore>, PhantomData<&'a OwnedDragDataStore>);

impl LentDragDataStore<'_> {
    pub(crate) fn to_rc(&self) -> Rc<DragDataStore> {
        let store = self.0.as_ptr();
        // SAFETY: The C++ owner lends a live strong reference from Rc::into_raw.
        unsafe {
            Rc::increment_strong_count(store);
            Rc::from_raw(store)
        }
    }
}

impl Drop for OwnedDragDataStore {
    fn drop(&mut self) {
        // SAFETY: This handle owns the reference from Rc::into_raw.
        unsafe { Rc::decrement_strong_count(self.0.as_ptr()) };
    }
}

#[repr(C)]
pub(super) struct DragDataStoreItemView {
    type_string: usize,
    data: usize,
    is_file: bool,
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn web_rust_drag_data_store_create() -> OwnedDragDataStore {
    let store = Rc::into_raw(DragDataStore::create()).cast_mut();
    OwnedDragDataStore(NonNull::new(store).expect("Rc::into_raw produces a non-null pointer"))
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn web_rust_drag_data_store_unref(_: OwnedDragDataStore) {}

#[unsafe(no_mangle)]
pub(super) extern "C" fn web_rust_drag_data_store_set_mode(store: &DragDataStore, mode: Mode) {
    store.set_mode(mode);
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn web_rust_drag_data_store_size(store: &DragDataStore) -> usize {
    store.len()
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn web_rust_drag_data_store_item(store: &DragDataStore, index: usize) -> DragDataStoreItemView {
    let items = store.item_list.borrow();
    let item = &items[index];
    DragDataStoreItemView {
        type_string: item.type_string.clone().into_raw(),
        data: item.text().into_raw(),
        is_file: item.is_file(),
    }
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn web_rust_drag_data_store_file_data_as_base64(
    store: &DragDataStore,
    index: usize,
    result: &mut Base64Result,
) {
    let items = store.item_list.borrow();
    let bytes = match &items[index].data {
        DragDataStoreItemData::Text(_) => &[],
        DragDataStoreItemData::File { data, .. } => data.as_slice(),
    };
    // SAFETY: The encoder reads the bytes during this call and writes the result to the C++ caller.
    unsafe { web_drag_data_store_encode_file_data(Span::new(bytes), result) };
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn web_rust_drag_data_store_add_text(
    store: &DragDataStore,
    type_string: LentUtf16FlyString<'_>,
    data: LentUtf16String<'_>,
) {
    store.add_text(type_string.to_utf16_fly_string(), data.to_utf16_string());
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn web_rust_drag_data_store_add_file(
    store: &DragDataStore,
    type_string: LentUtf16FlyString<'_>,
    data: NativeFileBytes,
    name: LentUtf16String<'_>,
) {
    store.add_file_data(
        type_string.to_utf16_fly_string(),
        FileBytes::Native(data),
        name.to_utf16_string(),
        None,
    );
}
