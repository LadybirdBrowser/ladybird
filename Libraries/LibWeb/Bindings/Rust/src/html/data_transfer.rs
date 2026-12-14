/*
 * Copyright (c) 2024, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! DataTransfer, https://html.spec.whatwg.org/multipage/dnd.html#the-datatransfer-interface

use core::cell::{self, Cell, RefCell};
use std::rc::Rc;

use ak::{Utf16FlyString, Utf16String};
use libgfx_rust::IntPoint;
use libjs_rust::api::{GcRefCell, MarkedVec, Must, Object, Trace, Utf16View, Value, Vm};

use super::data_transfer_item::DataTransferItem;
use super::data_transfer_item_list::DataTransferItemList;
use super::drag_data_store::{DragDataStore, DragImage, Mode};
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::{CppInterface, ToJs, frozen_array_to_js, sequence_to_js};
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::setlike::WorldEntries;
use crate::bindings::world::BrandedCallContext;
use crate::file_api::file::File;
use crate::file_api::file_list::FileList;

#[derive(Trace)]
pub(crate) struct DataTransfer {
    #[gc(untraced)]
    store: RefCell<Option<Rc<DragDataStore>>>,
    #[gc(untraced)]
    drop_effect: RefCell<Utf16FlyString>,
    #[gc(untraced)]
    effect_allowed: RefCell<Utf16FlyString>,
    items: Cell<Option<Ref<DataTransferItemList>>>,
    item_list: GcRefCell<Vec<Ref<DataTransferItem>>>,
    files: Cell<Option<Ref<FileList>>>,
    /// The file items in the drag data store that `files` holds the files of, with their File objects.
    item_files: GcRefCell<Vec<(Ref<DataTransferItem>, Ref<File>)>>,
    #[gc(untraced)]
    types: RefCell<Vec<Utf16String>>,
    types_arrays: WorldEntries<Object>,
    #[gc(untraced)]
    was_constructed: Cell<bool>,
}

impl Wrappable for DataTransfer {}

impl DataTransfer {
    pub(crate) fn create(vm: &Vm, store: Rc<DragDataStore>) -> Ref<Self> {
        let count = store.len();
        let transfer = allocate(vm, |_| Self {
            store: RefCell::new(Some(store)),
            drop_effect: RefCell::new(Utf16FlyString::from_utf8("none")),
            effect_allowed: RefCell::new(Utf16FlyString::from_utf8("none")),
            items: Cell::default(),
            item_list: GcRefCell::new(Vec::with_capacity(count)),
            files: Cell::default(),
            item_files: GcRefCell::new(Vec::new()),
            types: RefCell::default(),
            types_arrays: WorldEntries::default(),
            was_constructed: Cell::new(false),
        });

        for index in 0..count {
            Self::append_item(&transfer, vm, index);
        }
        transfer.update_types();
        transfer
    }

    // https://html.spec.whatwg.org/multipage/dnd.html#dom-datatransfer
    pub(crate) fn construct(cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Self>> {
        // 1. Set the drag data store's item list to be an empty list.
        // 2. Set the drag data store's mode to read/write mode.
        let store = DragDataStore::create();
        store.set_mode(Mode::ReadWrite);

        // 3. Set the dropEffect and effectAllowed to "none".
        // NB: create() sets both to "none".
        let transfer = Self::create(cx.vm(), store);
        transfer.was_constructed.set(true);
        Ok(transfer)
    }

    // https://html.spec.whatwg.org/multipage/dnd.html#dom-datatransfer-dropeffect
    pub(crate) fn drop_effect(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(Utf16String::from(&*self.drop_effect.borrow()))
    }

    pub(crate) fn set_drop_effect(&self, _: &BrandedCallContext<'_>, effect: Utf16String) -> WebIdlResult<()> {
        self.set_drop_effect_value(Utf16FlyString::from_utf16_string(&effect));
        Ok(())
    }

    pub(super) fn set_drop_effect_value(&self, effect: Utf16FlyString) {
        // On setting, if the new value is one of "none", "copy", "link", or "move", then the attribute's current value
        // must be set to the new value. Other values must be ignored.
        let value = Utf16String::from(&effect);
        if ["none", "copy", "link", "move"].iter().any(|valid| value == *valid) {
            *self.drop_effect.borrow_mut() = effect;
        }
    }

    // https://html.spec.whatwg.org/multipage/dnd.html#dom-datatransfer-effectallowed
    pub(crate) fn effect_allowed(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(Utf16String::from(&*self.effect_allowed.borrow()))
    }

    pub(crate) fn set_effect_allowed(&self, _: &BrandedCallContext<'_>, effect: Utf16String) -> WebIdlResult<()> {
        // On setting, if the drag data store's mode is the read/write mode and the new value is one of "none", "copy",
        // "copyLink", "copyMove", "link", "linkMove", "move", "all", or "uninitialized", then the attribute's current
        // value must be set to the new value. Otherwise, it must be left unchanged.
        if self
            .store
            .borrow()
            .as_ref()
            .is_some_and(|store| store.mode() == Mode::ReadWrite)
        {
            self.set_effect_allowed_internal(Utf16FlyString::from_utf16_string(&effect));
        }
        Ok(())
    }

    pub(super) fn set_effect_allowed_internal(&self, effect: Utf16FlyString) {
        // AD-HOC: We need to be able to set the effectAllowed attribute internally regardless of the state of the drag
        //         data store.
        let value = Utf16String::from(&effect);
        if [
            "none",
            "copy",
            "copyLink",
            "copyMove",
            "link",
            "linkMove",
            "move",
            "all",
            "uninitialized",
        ]
        .iter()
        .any(|valid| value == *valid)
        {
            *self.effect_allowed.borrow_mut() = effect;
        }
    }

    // https://html.spec.whatwg.org/multipage/dnd.html#dom-datatransfer-items
    pub(crate) fn items(this: &Ref<Self>, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DataTransferItemList>> {
        // The items attribute must return a DataTransferItemList object associated with the DataTransfer object.
        Ok(this.items.get().unwrap_or_else(|| {
            let items = DataTransferItemList::create(cx.vm(), *this);
            this.items.set(Some(items));
            items
        }))
    }

    // https://html.spec.whatwg.org/multipage/dnd.html#dom-datatransfer-setdragimage
    pub(crate) fn set_drag_image(
        &self,
        _: &BrandedCallContext<'_>,
        image: CppInterface,
        x: i32,
        y: i32,
    ) -> WebIdlResult<()> {
        // 1. If the DataTransfer object is no longer associated with a drag data store, return. Nothing happens.
        let store = self.store.borrow();
        let Some(store) = store.as_ref() else {
            return Ok(());
        };

        // 2. If the drag data store's mode is not the read/write mode, return. Nothing happens.
        if store.mode() != Mode::ReadWrite {
            return Ok(());
        }

        // OPTIMIZATION: Nothing reads the bitmap of a DataTransfer that a script constructed, which starts no drag.
        if self.was_constructed.get() {
            return Ok(());
        }

        // 3. If image is an img element, then set the drag data store bitmap to the element's image (at its natural
        //    size); otherwise, set the drag data store bitmap to an image generated from the given element (the exact
        //    mechanism for doing so is not currently specified).
        store.set_bitmap(DragImage::generate_from(image));

        // 4. Set the drag data store hot spot coordinate to the given x, y coordinate.
        store.set_hot_spot_coordinate(IntPoint { x, y });
        Ok(())
    }

    pub(super) fn drop_effect_value(&self) -> Utf16FlyString {
        self.drop_effect.borrow().clone()
    }

    pub(super) fn effect_allowed_value(&self) -> Utf16FlyString {
        self.effect_allowed.borrow().clone()
    }

    pub(super) fn disassociate_from_store(&self, vm: &Vm) {
        self.store.borrow_mut().take();
        self.update_types();
        self.refresh_files(vm);
    }

    pub(super) fn store(&self) -> Option<cell::Ref<'_, DragDataStore>> {
        cell::Ref::filter_map(self.store.borrow(), Option::as_deref).ok()
    }

    pub(super) fn item(&self, index: usize) -> Ref<DataTransferItem> {
        self.item_list.borrow()[index]
    }

    // https://html.spec.whatwg.org/multipage/dnd.html#dom-datatransfer-types
    pub(crate) fn types(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
        // The types attribute must return this DataTransfer object's types array.
        let array = self.types_arrays.get_or_create(cx, || {
            let types = self.types.borrow().clone();
            let array = sequence_to_js(cx, types, |r#type| r#type.to_js(cx));
            frozen_array_to_js(cx, array).must().as_object()
        });
        Ok(Value::from_object(array))
    }

    // https://html.spec.whatwg.org/multipage/dnd.html#dom-datatransfer-getdata
    pub(crate) fn get_data(&self, _: &BrandedCallContext<'_>, format: Utf16String) -> WebIdlResult<Utf16String> {
        // 1. If the DataTransfer object is no longer associated with a drag data store, then return the empty string.
        let store = self.store.borrow();
        let Some(store) = store.as_ref() else {
            return Ok(Utf16String::default());
        };

        // 2. If the drag data store's mode is the protected mode, then return the empty string.
        if store.mode() == Mode::Protected {
            return Ok(Utf16String::default());
        }

        // 3. Let format be the first argument, converted to ASCII lowercase.
        // 4. Let convert-to-URL be false.
        // 5. If format equals "text", change it to "text/plain".
        // 6. If format equals "url", change it to "text/uri-list" and set convert-to-URL to true.
        let format = normalize_format(&format);

        // 7. If there is no item in the drag data store item list whose kind is text and whose type string is equal to
        //    format, return the empty string.
        let index = (0..store.len()).find(|&index| {
            let (is_file, type_string, _) = store.item(index);
            !is_file && Utf16View::of_fly_string(&type_string).equals_ignoring_ascii_case(format)
        });
        let Some(index) = index else {
            return Ok(Utf16String::default());
        };

        // 8. Let result be the data of the item in the drag data store item list whose kind is Plain Unicode string and
        //    whose type string is equal to format.
        let (_, _, result) = store.item(index);

        // FIXME: 9. If convert-to-URL is true, then parse result as appropriate for text/uri-list data, and then set
        //           result to the first URL from the list, if any, or the empty string otherwise.

        // 10. Return result.
        Ok(result)
    }

    // https://html.spec.whatwg.org/multipage/dnd.html#dom-datatransfer-setdata
    pub(crate) fn set_data(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        format: Utf16String,
        data: Utf16String,
    ) -> WebIdlResult<()> {
        // 1. If the DataTransfer object is no longer associated with a drag data store, return. Nothing happens.
        let store = this.store.borrow();
        let Some(store) = store.as_ref() else {
            return Ok(());
        };

        // 2. If the drag data store's mode is not the read/write mode, return. Nothing happens.
        if store.mode() != Mode::ReadWrite {
            return Ok(());
        }

        // 3. Let format be the first argument, converted to ASCII lowercase.
        let format = format.to_ascii_lowercase();

        // 4. If format equals "text", change it to "text/plain". If format equals "url", change it to "text/uri-list".
        let format = normalize_format(&format).to_utf16_fly_string();

        // 5. Remove the item in the drag data store item list whose kind is text and whose type string is equal to
        //    format, if there is one.
        let previous_item = (0..store.len()).find(|&index| {
            let (is_file, type_string, _) = store.item(index);
            !is_file && type_string == format
        });
        if let Some(index) = previous_item {
            this.remove_item(cx.vm(), index);
        }

        // 6. Add an item to the drag data store item list whose kind is text, whose type string is equal to format, and
        //    whose data is the string given by the method's second argument.
        store.add_text(format, data);
        Self::did_add_item(this, cx.vm());
        Ok(())
    }

    // https://html.spec.whatwg.org/multipage/dnd.html#dom-datatransfer-cleardata
    pub(crate) fn clear_data(&self, cx: &BrandedCallContext<'_>, format: Option<Utf16String>) -> WebIdlResult<()> {
        // 1. If the DataTransfer object is no longer associated with a drag data store, return. Nothing happens.
        let store = self.store.borrow();
        let Some(store) = store.as_ref() else {
            return Ok(());
        };

        // 2. If the drag data store's mode is not the read/write mode, return. Nothing happens.
        if store.mode() != Mode::ReadWrite {
            return Ok(());
        }

        // 3. If the method was called with no arguments, remove each item in the drag data store item list whose kind is
        //    Plain Unicode string, and return.
        let Some(format) = format else {
            self.remove_text_items(cx.vm(), store, |_| true);
            return Ok(());
        };

        // 4. Set format to format, converted to ASCII lowercase.
        // 5. If format equals "text", change it to "text/plain". If format equals "url", change it to "text/uri-list".
        let format = normalize_format(&format);

        // 6. Remove the item in the drag data store item list whose kind is text and whose type string is equal to
        //    format, if there is one.
        self.remove_text_items(cx.vm(), store, |type_string| {
            Utf16View::of_fly_string(type_string).equals_ignoring_ascii_case(format)
        });
        Ok(())
    }

    // https://html.spec.whatwg.org/multipage/dnd.html#dom-datatransfer-files
    // NB: The attribute is [SameObject], so the same FileList is returned each time. It is live: every change to the
    //     drag data store refreshes it.
    pub(crate) fn files(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<FileList>> {
        let vm = cx.vm();
        let files = self.files.get().unwrap_or_else(|| {
            let files = allocate(vm, |defer_gc| FileList::new(defer_gc, &[]));
            self.files.set(Some(files));
            files
        });
        self.refresh_files(vm);
        Ok(files)
    }

    /// Refreshes the FileList the files attribute returned, if any, to the files of the drag data store. The file of an
    /// item keeps its File object for as long as the item stays in the store.
    fn refresh_files(&self, vm: &Vm) {
        let Some(files) = self.files.get() else {
            // NB: Without a FileList to refresh, the cached files of the items still in the drag data store are kept
            //     for when the attribute is first read, and those of the others let go.
            let mut item_files = self.item_files.borrow_mut(vm);
            if self.store.borrow().is_none() {
                item_files.clear();
            } else {
                item_files.retain(|(item, _)| !item.was_removed());
            }
            return;
        };
        let item_files = MarkedVec::new(vm);

        // 1. Start with an empty list L.
        // 2. If the DataTransfer object is no longer associated with a drag data store, the FileList is empty. Return
        //    the empty list L.
        // 3. If the drag data store's mode is the protected mode, return the empty list L.
        let store = self.store.borrow();
        if let Some(store) = store.as_ref().filter(|store| store.mode() != Mode::Protected) {
            // 4. For each item in the drag data store item list whose kind is File, add the item's data (the file, in
            //    particular its name and contents, as well as its type) to the list L.
            // NB: The cached files are of a subsequence of the items in the same order, as items are only appended or
            //     removed, so one pass over both finds the file of each item that still has one.
            let cached = self.item_files.borrow();
            let mut cached = cached.iter().peekable();
            for (index, &item) in self.item_list.borrow().iter().enumerate() {
                if !store.item(index).0 {
                    continue;
                }
                while cached
                    .next_if(|(cached_item, _)| *cached_item != item && cached_item.was_removed())
                    .is_some()
                {}
                let file = match cached.next_if(|(cached_item, _)| *cached_item == item) {
                    Some(&(_, file)) => file,
                    None => store.create_file(vm, index),
                };
                item_files.push((item, file));
            }
        }
        drop(store);

        // 5. The files found by these steps are those in the list L.
        files.clear(vm);
        for index in 0..item_files.len() {
            files.add_file(vm, item_files.get(index).expect("the index is in range").1);
        }
        *self.item_files.borrow_mut(vm) = item_files.to_vec();
    }

    fn append_item(this: &Ref<Self>, vm: &Vm, index: usize) -> Ref<DataTransferItem> {
        let item = DataTransferItem::create(vm, *this, index);
        this.item_list.borrow_mut(vm).push(item);
        item
    }

    pub(super) fn did_add_item(this: &Ref<Self>, vm: &Vm) -> Ref<DataTransferItem> {
        let index = this.item_list.borrow().len();
        let item = Self::append_item(this, vm, index);
        this.update_types();
        this.refresh_files(vm);
        item
    }

    /// Adds the item of the file `file` that script added to the drag data store, which the files attribute shows as
    /// that same File object.
    // INTEROP: Other engines return the very File that script added, rather than a new one with the same data.
    pub(super) fn did_add_file_item(this: &Ref<Self>, vm: &Vm, file: Ref<File>) -> Ref<DataTransferItem> {
        let index = this.item_list.borrow().len();
        let item = Self::append_item(this, vm, index);
        this.item_files.borrow_mut(vm).push((item, file));
        this.update_types();
        this.refresh_files(vm);
        item
    }

    pub(super) fn remove_item(&self, vm: &Vm, index: usize) {
        let mut items = self.item_list.borrow_mut(vm);
        let store = self.store().expect("removing an item requires a drag data store");
        store.remove_item(index);
        items.remove(index).set_index(None);
        for (index, item) in items.iter().enumerate().skip(index) {
            item.set_index(Some(index));
        }
        drop(items);
        self.update_types();
        self.refresh_files(vm);
    }

    fn remove_text_items(&self, vm: &Vm, store: &DragDataStore, matches: impl Fn(&Utf16FlyString) -> bool) {
        for index in (0..store.len()).rev() {
            let (is_file, type_string, _) = store.item(index);
            if !is_file && matches(&type_string) {
                self.remove_item(vm, index);
            }
        }
    }

    // https://html.spec.whatwg.org/multipage/dnd.html#concept-datatransfer-types
    fn update_types(&self) {
        // 1. Let L be an empty sequence.
        let mut types = Vec::new();

        // 2. If the DataTransfer object is still associated with a drag data store:
        if let Some(store) = self.store.borrow().as_ref() {
            let mut contains_file = false;

            // 1. For each item in the DataTransfer object's drag data store item list whose kind is text, add an entry
            //    to L consisting of the item's type string.
            for index in 0..store.len() {
                let (is_file, type_string, _) = store.item(index);
                if is_file {
                    contains_file = true;
                } else {
                    types.push(Utf16String::from(type_string));
                }
            }

            // 2. If there are any items in the DataTransfer object's drag data store item list whose kind is File, then
            //    add an entry to L consisting of the string "Files". (This value can be distinguished from the other
            //    values because it is not lowercase.)
            if contains_file {
                types.push(Utf16String::from_ascii(b"Files"));
            }
        }

        // 3. Set the DataTransfer object's types array to the result of creating a frozen array from L.
        *self.types.borrow_mut() = types;
        self.types_arrays.clear();
    }
}

fn normalize_format(format: &Utf16String) -> Utf16View<'_> {
    let format = Utf16View::of_string(format);
    if format.equals_ignoring_ascii_case(Utf16View::Ascii(b"text")) {
        Utf16View::Ascii(b"text/plain")
    } else if format.equals_ignoring_ascii_case(Utf16View::Ascii(b"url")) {
        Utf16View::Ascii(b"text/uri-list")
    } else {
        format
    }
}
