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
use libgfx_rust::IntPoint;
use libjs_rust::api::{Gc, Realm, Utf16View, Vm};

use crate::bindings::conversions::CppInterface;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{Inherits, Ref, allocate};
use crate::bindings::lent_string::{LentUtf16FlyString, LentUtf16String};
use crate::entries_api::file_system_entry::AnyFileSystemEntry;
use crate::entries_api::file_system_file_entry::FileSystemFileEntry;
use crate::file_api::blob::{Blob, BlobBytes, BlobPropertyBag, EndingType};
use crate::file_api::file::{File, FilePropertyBag};
use crate::file_api::file_range::{FileRange, FileReadError};

unsafe extern "C" {
    fn web_drag_data_store_delete_byte_buffer(owner: NonNull<NativeByteBuffer>);
    fn web_drag_data_store_encode_file_data(bytes: Span<'_, u8>, result: &mut Base64Result);
    fn web_drag_data_store_generate_drag_image(element: NonNull<c_void>) -> *mut NativeDragImage;
    fn web_drag_data_store_delete_drag_image(image: NonNull<NativeDragImage>);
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

#[repr(C)]
pub(super) struct NativeDragImage {
    _opaque: [u8; 0],
}

pub(super) struct DragImage(NonNull<NativeDragImage>);

/// An image that shows what is being dragged, and the point in it that goes under the cursor, in CSS pixels from its
/// left and top sides.
pub(super) struct DragFeedback<'a> {
    pub(super) image: &'a DragImage,
    pub(super) hot_spot: (f64, f64),
}

impl DragImage {
    pub(super) fn generate_from(element: CppInterface) -> Option<Self> {
        // SAFETY: The element is live, and LibWeb hands over an image that it allocated with new, or null.
        NonNull::new(unsafe { web_drag_data_store_generate_drag_image(element.cell_ptr()) }).map(Self)
    }

    /// An image that LibWeb allocated with new, or none.
    ///
    /// # Safety
    ///
    /// `image` must be null or an image that LibWeb allocated with new, whose ownership passes to the result.
    pub(super) unsafe fn adopt(image: *mut NativeDragImage) -> Option<Self> {
        NonNull::new(image).map(Self)
    }

    pub(super) fn as_ptr(&self) -> *const NativeDragImage {
        self.0.as_ptr()
    }
}

impl Drop for DragImage {
    fn drop(&mut self) {
        // SAFETY: LibWeb transferred ownership of the image to this value.
        unsafe { web_drag_data_store_delete_drag_image(self.0) };
    }
}

pub(super) enum FileBytes {
    /// The bytes of a File that script added, or a file that the user chose, which the Files made from the item refer
    /// to rather than reading.
    Blob(Blob),
    Native(NativeFileBytes),
}

impl FileBytes {
    /// The bytes of a file that the user chose, which stay on disk until they are read.
    pub(super) fn of_file(range: FileRange, type_string: &Utf16FlyString) -> Self {
        Self::Blob(Blob::with_file_range(range, Utf16String::from(type_string)))
    }

    /// The bytes, which are read from the file the user chose, if they are those of one, over the connection to the
    /// Hub of the settings object's agent.
    fn read_for(&self, settings_object: &CppEnvironmentSettingsObject) -> Result<Vec<u8>, FileReadError> {
        match self {
            Self::Blob(blob) => blob.read_bytes_for(settings_object).map(BlobBytes::into_vec),
            Self::Native(data) => Ok(data.as_slice().to_vec()),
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
    File { data: FileBytes, name: Utf16String },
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
    bitmap: RefCell<Option<DragImage>>,
    // https://html.spec.whatwg.org/multipage/dnd.html#drag-data-store-hot-spot-coordinate
    hot_spot_coordinate: Cell<Option<IntPoint>>,
    // https://html.spec.whatwg.org/multipage/dnd.html#drag-data-store-default-feedback
    default_feedback: RefCell<Option<(DragImage, (f64, f64))>>,
}

impl DragDataStore {
    pub(super) fn create() -> Rc<Self> {
        Rc::new(Self {
            item_list: RefCell::default(),
            mode: Cell::new(Mode::Protected),
            allowed_effects_state: RefCell::new(Utf16FlyString::from_utf8("uninitialized")),
            bitmap: RefCell::default(),
            hot_spot_coordinate: Cell::default(),
            default_feedback: RefCell::default(),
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
        *self.bitmap.borrow_mut() = bitmap;
    }

    pub(super) fn set_hot_spot_coordinate(&self, coordinate: IntPoint) {
        self.hot_spot_coordinate.set(Some(coordinate));
    }

    pub(super) fn set_default_feedback(&self, image: DragImage, hot_spot: (f64, f64)) {
        *self.default_feedback.borrow_mut() = Some((image, hot_spot));
    }

    /// Calls `show` with the feedback of the drag-and-drop operation, if any: the drag data store bitmap, with the drag
    /// data store hot spot coordinate, or else the drag data store default feedback.
    pub(super) fn with_feedback(&self, show: impl FnOnce(Option<DragFeedback<'_>>)) {
        let bitmap = self.bitmap.borrow();
        if let Some(image) = bitmap.as_ref() {
            let hot_spot = self.hot_spot_coordinate.get().unwrap_or_default();
            return show(Some(DragFeedback {
                image,
                hot_spot: (f64::from(hot_spot.x), f64::from(hot_spot.y)),
            }));
        }
        let default_feedback = self.default_feedback.borrow();
        show(default_feedback.as_ref().map(|(image, hot_spot)| DragFeedback {
            image,
            hot_spot: *hot_spot,
        }));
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

    pub(super) fn add_file_data(&self, type_string: Utf16FlyString, data: FileBytes, name: Utf16String) {
        self.item_list.borrow_mut().push(DragDataStoreItem {
            type_string,
            data: DragDataStoreItemData::File { data, name },
        });
    }

    pub(super) fn add_file(&self, file: Ref<File>) {
        let blob = file.parent();
        let type_string = Utf16FlyString::from_utf16_string(&blob.type_string().to_ascii_lowercase());
        self.add_file_data(
            type_string,
            FileBytes::Blob(blob.with_same_bytes(blob.type_string().clone())),
            file.name_string().clone(),
        );
    }

    pub(super) fn remove_item(&self, index: usize) {
        self.item_list.borrow_mut().remove(index);
    }

    pub(super) fn create_file(&self, vm: &Vm, index: usize) -> Ref<File> {
        let file = {
            let items = self.item_list.borrow();
            let item = &items[index];
            let DragDataStoreItemData::File { data, name } = &item.data else {
                unreachable!("the item is a file");
            };
            let options = FilePropertyBag {
                parent: BlobPropertyBag {
                    endings: EndingType::Transparent,
                    r#type: Utf16String::from(&item.type_string),
                },
                // FIXME: Fill in other fields (e.g. last_modified).
                last_modified: None,
            };
            match data {
                FileBytes::Blob(blob) => File::create_with_bytes_of(blob, name.clone(), &options),
                FileBytes::Native(data) => File::create(data.as_slice().to_vec(), name.clone(), &options),
            }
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
    settings_object: *mut c_void,
    result: &mut Base64Result,
) -> bool {
    // SAFETY: C++ passes a live settings object.
    let settings_object = unsafe { CppEnvironmentSettingsObject::from_raw(settings_object) };
    let items = store.item_list.borrow();
    let bytes = match &items[index].data {
        DragDataStoreItemData::Text(_) => Vec::new(),
        DragDataStoreItemData::File { data, .. } => match data.read_for(&settings_object) {
            Ok(bytes) => bytes,
            Err(_) => return false,
        },
    };
    // SAFETY: The encoder reads the bytes during this call and writes the result to the C++ caller.
    unsafe { web_drag_data_store_encode_file_data(Span::new(&bytes), result) };
    true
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
    );
}

/// Adds a file that the user chose, whose grant C++ hands over.
///
/// # Safety
///
/// `grant` must be a reference to a live FileGrant that C++ hands over.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn web_rust_drag_data_store_add_granted_file(
    store: &DragDataStore,
    type_string: LentUtf16FlyString<'_>,
    grant: *mut c_void,
    name: LentUtf16String<'_>,
) {
    let type_string = type_string.to_utf16_fly_string();
    // SAFETY: The caller hands the grant over.
    let range = unsafe { FileRange::of_whole_file(grant) };
    let data = FileBytes::of_file(range, &type_string);
    store.add_file_data(type_string, data, name.to_utf16_string());
}
