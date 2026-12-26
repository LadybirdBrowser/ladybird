/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The picker that the user interface shows for an input or a select element of a page, one at a time, and what the
//! element does once it closes, https://html.spec.whatwg.org/multipage/input.html#show-the-picker,-if-applicable.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::{Span, Utf16FlyString, Utf16String};
use libjs_rust::api::{Trace, Vm};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::hooks::{InputPicker, SelectPickerItem, SelectPickerItemKind};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::html::pickers;

use super::state::{PageState, PageStateRef};
use crate::bindings::cpp_cell::{CppCell, WeakCppCell};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::dom::document::{CppDocument, WeakCppDocument, document_of};

unsafe extern "C" {
    /// Has the client show the items below the element, and answers where, in CSS pixels. The client answers with the
    /// ID of the request, or shows the items in the drop-down box that already shows if the ID is 0.
    fn web_page_client_request_select_dropdown(
        element: *mut c_void,
        items: Span<'_, SelectPickerItem>,
        request_id: u64,
        anchor: &mut [f64; 4],
    );
    fn web_page_client_close_select_dropdown(document: *mut c_void);
    /// Has the client show the color picker with the color, as Color::from_bgra() takes it. The client answers with the
    /// ID of the request.
    fn web_page_client_request_color_picker(input: *mut c_void, request_id: u64, color: u32);
    fn web_page_client_request_date_picker(input: *mut c_void, input_type: usize, value: usize);
    fn web_page_client_request_file_picker(input: *mut c_void);
    /// Has the client close the color, date, or file picker that shows.
    fn web_page_client_withdraw_picker(document: *mut c_void);
}

enum Picker {
    Color { request_id: u64, value_before: Utf16String },
    Date { input_type: Utf16FlyString },
    File,
    Select,
}

struct ShownPicker {
    picker: Picker,
    target: WeakCppCell,
    /// The document that the target was in when it opened the picker.
    document: WeakCppDocument,
}

impl ShownPicker {
    fn target(&self) -> Option<DomNode> {
        let target = self.target.get()?;
        // SAFETY: The target is an element.
        unsafe { DomNode::from_ptr(target.as_ptr()) }
    }

    /// The document that the target is in, or where the target is gone, the one that it opened the picker in.
    fn document(&self, vm: &Vm) -> Option<CppDocument> {
        self.target()
            .map(|target| document_of(vm, target.cell()))
            .or_else(|| self.document.get())
    }
}

/// An item of the drop-down box that shows, which tests ask for.
struct SelectItem {
    kind: SelectPickerItemKind,
    /// Whether the option is selected, or the suggestion highlighted.
    selected: bool,
    disabled: bool,
    id: u32,
    label: Utf16String,
    value: Utf16String,
}

#[derive(Default, Trace)]
pub(super) struct Pickers {
    #[gc(untraced = "the reference to the target is weak")]
    shown: RefCell<Option<ShownPicker>>,
    #[gc(untraced = "it holds no GC cells")]
    select_items: RefCell<Vec<SelectItem>>,
    /// Where the last drop-down box was asked for, in CSS pixels.
    select_anchor: Cell<[f64; 4]>,
    select_request_id: Cell<u64>,
    color_picker_request_id: Cell<u64>,
}

impl Pickers {
    /// Whether the picker that shows is for the element.
    fn shows_for(&self, element: DomNode) -> bool {
        self.shown.borrow().as_ref().and_then(ShownPicker::target) == Some(element)
    }

    fn shows_select(&self) -> bool {
        matches!(&*self.shown.borrow(), Some(shown) if matches!(shown.picker, Picker::Select))
    }

    fn set_shown(&self, vm: &Vm, picker: Picker, target: DomNode) {
        let document = document_of(vm, target.cell()).downgrade(vm);
        // SAFETY: The element is live.
        let target = WeakCppCell::new(vm, &unsafe { CppCell::from_raw(target.as_ptr()) });
        self.shown.replace(Some(ShownPicker {
            picker,
            target,
            document,
        }));
    }

    /// Notes that the drop-down box closed, and answers its element, if that is still there.
    fn take_select(&self) -> Option<DomNode> {
        self.select_items.take();
        self.shown.take()?.target()
    }
}

impl PageState {
    /// Closes the color, date, or file picker that shows, without an answer.
    fn withdraw_picker(&self, vm: &Vm, document: &CppDocument) {
        // The client's answer then finds no picker, and runs no script.
        if let Some(input) = self.pickers.shown.take().and_then(|shown| shown.target()) {
            pickers::picker_withdrawn(on_main_thread(vm), input.cell());
        }
        // SAFETY: The document is live.
        unsafe { web_page_client_withdraw_picker(document.as_ptr()) };
    }

    /// Closes the picker that shows, whichever it is, without an answer.
    fn close_shown_picker(&self, vm: &Vm, document: &CppDocument) {
        if self.pickers.shows_select() {
            self.select_dropdown_closed(vm, self.select_dropdown_request_id(), None);
            // SAFETY: The document is live.
            unsafe { web_page_client_close_select_dropdown(document.as_ptr()) };
        } else {
            self.withdraw_picker(vm, document);
        }
    }

    /// Closes the picker that shows, if its document is no longer fully active. That document may be destroyed only some
    /// time after its frame was removed, and until then, its picker must not block another one.
    fn close_picker_of_inactive_document(&self, vm: &Vm, document: &CppDocument) {
        let is_inactive = self.pickers.shown.borrow().as_ref().is_some_and(|shown| {
            // The options in a drop-down box are of no use without its element.
            if matches!(shown.picker, Picker::Select) && shown.target().is_none() {
                return true;
            }
            shown
                .document(vm)
                .is_none_or(|document_of_picker| !document_of_picker.is_fully_active())
        });
        if is_inactive {
            self.close_shown_picker(vm, document);
        }
    }

    fn show_picker(&self, vm: &Vm, input: DomNode, picker: InputPicker) -> bool {
        self.close_picker_of_inactive_document(vm, &document_of(vm, input.cell()));
        // NB: Where another picker is showing, no picker opens for this input.
        if self.pickers.shown.borrow().is_some() {
            return self.pickers.shows_for(input);
        }
        let cx = on_main_thread(vm);
        // SAFETY (of each request): The input element is live, and the strings are lent for the call.
        match picker {
            InputPicker::File => {
                self.pickers.set_shown(vm, Picker::File, input);
                unsafe { web_page_client_request_file_picker(input.as_ptr()) };
            }
            InputPicker::Color => {
                let value_before = dom_bindings::input_value(cx, input.cell());
                // A color picked in a picker that has since closed must not reach the next input.
                let request_id = self.pickers.color_picker_request_id.get() + 1;
                self.pickers.color_picker_request_id.set(request_id);
                self.pickers.set_shown(
                    vm,
                    Picker::Color {
                        request_id,
                        value_before,
                    },
                    input,
                );
                let color = pickers::color(cx, input.cell());
                unsafe { web_page_client_request_color_picker(input.as_ptr(), request_id, color) };
            }
            InputPicker::Date => {
                let input_type = pickers::type_keyword(cx, input.cell());
                let value = dom_bindings::input_value(cx, input.cell());
                let raw_input_type = input_type.raw_identity();
                self.pickers.set_shown(vm, Picker::Date { input_type }, input);
                unsafe { web_page_client_request_date_picker(input.as_ptr(), raw_input_type, value.raw_identity()) };
            }
        }
        true
    }

    fn request_select_dropdown(
        &self,
        vm: &Vm,
        element: DomNode,
        picker_items: Span<'_, SelectPickerItem>,
        items: Vec<SelectItem>,
    ) -> bool {
        self.close_picker_of_inactive_document(vm, &document_of(vm, element.cell()));
        let pickers = &self.pickers;
        // The select whose picker shows sends its options again when they change.
        let updates_the_picker = pickers.shows_select() && pickers.shows_for(element);
        if !updates_the_picker && pickers.shown.borrow().is_some() {
            return false;
        }
        // A choice in a picker that has since closed must not reach the next select.
        let request_id = if updates_the_picker {
            0
        } else {
            pickers.select_request_id.set(pickers.select_request_id.get() + 1);
            pickers.select_request_id.get()
        };
        pickers.set_shown(vm, Picker::Select, element);
        pickers.select_items.replace(items);
        let mut anchor = [0.0; 4];
        // SAFETY: The element is live, and C++ takes its own references to the strings before it calls the client.
        unsafe { web_page_client_request_select_dropdown(element.as_ptr(), picker_items, request_id, &mut anchor) };
        pickers.select_anchor.set(anchor);
        true
    }

    /// The client closed the drop-down box of the request, where the user chose the item with the ID, if any. Runs
    /// script.
    pub(crate) fn select_dropdown_closed(&self, vm: &Vm, request_id: u64, chosen_id: Option<u32>) {
        if !self.pickers.shows_select() || request_id != self.pickers.select_request_id.get() {
            return;
        }
        if let Some(target) = self.pickers.take_select() {
            pickers::select_dropdown_closed(on_main_thread(vm), target.cell(), chosen_id);
        }
    }

    // What tests ask of the drop-down box that shows.

    pub(crate) fn select_dropdown_request_id(&self) -> u64 {
        self.pickers.select_request_id.get()
    }

    pub(crate) fn select_dropdown_anchor(&self) -> [f64; 4] {
        self.pickers.select_anchor.get()
    }

    /// The suggestions of an input element, with the highlighted one starred.
    pub(crate) fn data_list_suggestions(&self) -> Utf16String {
        self.describe_items(SelectPickerItemKind::DataListSuggestion, ", ", |item, text| {
            text.extend_from_slice(&item.value.to_utf16());
            if !item.label.is_empty() {
                text.extend(" (".encode_utf16());
                text.extend_from_slice(&item.label.to_utf16());
                text.push(u16::from(b')'));
            }
        })
    }

    fn describe_items(
        &self,
        kind: SelectPickerItemKind,
        separator: &str,
        describe: impl Fn(&SelectItem, &mut Vec<u16>),
    ) -> Utf16String {
        let mut text = Vec::new();
        let items = self.pickers.select_items.borrow();
        for (index, item) in items.iter().filter(|item| item.kind == kind).enumerate() {
            if index > 0 {
                text.extend(separator.encode_utf16());
            }
            if item.selected {
                text.push(u16::from(b'*'));
            }
            describe(item, &mut text);
        }
        Utf16String::from_utf16(&text)
    }

    pub(crate) fn data_list_suggestion_id(&self, index: usize) -> Option<u32> {
        let items = self.pickers.select_items.borrow();
        let item = items.get(index)?;
        (item.kind == SelectPickerItemKind::DataListSuggestion).then_some(item.id)
    }

    /// The options of a select element, with the selected ones starred.
    pub(crate) fn select_dropdown_options(&self) -> Utf16String {
        self.describe_items(SelectPickerItemKind::Option, " | ", |item, text| {
            text.extend_from_slice(&item.label.to_utf16());
        })
    }

    pub(crate) fn select_dropdown_option_id(&self, label: &Utf16String, only_enabled: bool) -> Option<u32> {
        let items = self.pickers.select_items.borrow();
        let mut options = items.iter().filter(|item| item.kind == SelectPickerItemKind::Option);
        let option = options.find(|item| item.label == *label && !(only_enabled && item.disabled))?;
        Some(option.id)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_show_picker(input: &NodeCell, picker: InputPicker) -> bool {
    let vm = Vm::of_this_thread();
    PageState::of_document(&document_of(vm, input)).show_picker(vm, input.into(), picker)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_close_input_picker(input: &NodeCell, even_a_file_picker: bool) {
    let vm = Vm::of_this_thread();
    let document = document_of(vm, input);
    let page = PageState::of_document(&document);
    let closes = page
        .pickers
        .shown
        .borrow()
        .as_ref()
        .is_some_and(|shown| match shown.picker {
            Picker::Color { .. } | Picker::Date { .. } => true,
            Picker::File => even_a_file_picker,
            Picker::Select => false,
        });
    if closes && page.pickers.shows_for(input.into()) {
        page.withdraw_picker(vm, &document);
    }
}

/// # Safety
///
/// The items must hold strings, which pass to Rust.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_page_request_select_dropdown(
    element: &NodeCell,
    picker_items: Span<'_, SelectPickerItem>,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let owned = |string| unsafe { Utf16String::from_raw_owned(string) };
    let items = picker_items.as_slice().iter().map(|item| SelectItem {
        kind: item.kind,
        selected: item.selected,
        disabled: item.disabled,
        id: item.id,
        label: owned(item.label),
        value: owned(item.value),
    });
    let items = items.collect();
    let vm = Vm::of_this_thread();
    let document = document_of(vm, element);
    document.navigable().is_some()
        && PageState::of_document(&document).request_select_dropdown(vm, element.into(), picker_items, items)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_close_select_dropdown(element: &NodeCell) {
    let document = document_of(Vm::of_this_thread(), element);
    let pickers = &PageState::of_document(&document).pickers;
    if pickers.shows_select() && pickers.shows_for(element.into()) {
        pickers.take_select();
        // SAFETY: The document is live.
        unsafe { web_page_client_close_select_dropdown(document.as_ptr()) };
    }
}

/// The document is destroyed, and with it the element that a picker may show for.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_close_picker_of_destroyed_document(document: &NodeCell) {
    let vm = Vm::of_this_thread();
    let document = document_of(vm, document);
    let page = PageState::of_document(&document);
    let document_of_picker = match &*page.pickers.shown.borrow() {
        Some(shown) => shown.document(vm),
        None => return,
    };
    if document_of_picker.is_some_and(|document| !document.has_been_destroyed()) {
        return;
    }
    page.close_shown_picker(vm, &document);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_select_dropdown_closed(page: PageStateRef, request_id: u64, chosen_id: Option<&u32>) {
    page.select_dropdown_closed(Vm::of_this_thread(), request_id, chosen_id.copied());
}

/// The user picked the color, a simple color, if any, and closed the picker if `closed` says so. Runs script.
///
/// # Safety
///
/// `color` must refer to the raw word of a string, which passes to Rust.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_page_color_picker_update(
    page: PageStateRef,
    request_id: u64,
    color: Option<&usize>,
    closed: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let color = color.map(|color| unsafe { Utf16String::from_raw_owned(*color) });
    let shown = &page.pickers.shown;
    let (target, value_before) = match &*shown.borrow() {
        Some(picker) => match &picker.picker {
            Picker::Color {
                request_id: id,
                value_before,
            } if *id == request_id => (picker.target(), value_before.clone()),
            _ => return,
        },
        None => return,
    };
    if closed {
        shown.take();
    }
    let Some(target) = target else {
        return;
    };
    let cx = on_main_thread(Vm::of_this_thread());
    match color {
        Some(color) => pickers::did_pick_color(cx, target.cell(), color, closed),
        None if closed => pickers::did_dismiss_color_picker(cx, target.cell(), value_before),
        None => {}
    }
}

/// The user closed the date picker, having picked the value, if any. Runs script.
///
/// # Safety
///
/// `value` must refer to the raw word of a string, which passes to Rust.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_page_date_picker_closed(page: PageStateRef, value: Option<&usize>) {
    // SAFETY: Guaranteed by the caller.
    let value = value.map(|value| unsafe { Utf16String::from_raw_owned(*value) });
    let closed = page
        .pickers
        .shown
        .borrow_mut()
        .take_if(|shown| matches!(shown.picker, Picker::Date { .. }));
    let Some(closed) = closed else {
        return;
    };
    if let (Some(target), Picker::Date { input_type }) = (closed.target(), closed.picker) {
        let cx = on_main_thread(Vm::of_this_thread());
        // NB: A picker opened for another type of input gives a value that does not apply to this one.
        let value = value.filter(|_| pickers::type_keyword(cx, target.cell()) == input_type);
        pickers::date_picker_closed(cx, target.cell(), value);
    }
}

/// The user closed the file picker. Answers the input element that it was for, if that is still there.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_take_file_picker_target(page: PageStateRef) -> Option<NonNull<c_void>> {
    let closed = page
        .pickers
        .shown
        .borrow_mut()
        .take_if(|shown| matches!(shown.picker, Picker::File))?;
    NonNull::new(closed.target()?.as_ptr())
}
