/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2023-2026, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2023, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The selected files of an input element in the File Upload state,
//! https://html.spec.whatwg.org/multipage/input.html#file-upload-state-(type=file)
//!
//! The Rust bindings define FileList and File, which this crate cannot name, and register what this module does with
//! them. C++ reads the files that the user picks, see HTML/HTMLInputElement.cpp.

use core::ffi::c_void;
use core::ptr::NonNull;
use std::sync::OnceLock;

use super::event_loop::task::{TaskSource, queue_an_element_task};
use super::input_extras::{ensure_input_extras, input_extras};
use super::input_shadow_tree::update_file_input_shadow_tree;
use super::input_state::type_state;
use super::presentational_hints::has_attribute;
use crate::dom::dispatch::{CANCEL, CHANGE, EVENT_INIT_BUBBLES, EVENT_INIT_COMPOSED, INPUT, fire_an_event};
use crate::dom::element::as_element;
use crate::dom::element_core::INPUT_TYPE_STATE_FILE_UPLOAD;
use crate::dom::entry_node::EntryNode;
use crate::dom::node_ref::NodeRef;
use crate::dom::trace::InterfaceObjectRef;
use crate::html::input_state::set_is_open;
use crate::stage::MainThread;

/// What the Rust bindings do with the FileList and File objects, which register it with [`register_file_list_ops`].
pub struct FileListOps {
    /// A new FileList with no files.
    pub create: fn() -> InterfaceObjectRef,
    pub file_count: fn(list: InterfaceObjectRef) -> u32,
    /// The File at an index of the list, which keeps it alive.
    pub file: fn(list: InterfaceObjectRef, index: u32) -> Option<InterfaceObjectRef>,
    pub add_file: fn(list: InterfaceObjectRef, file: InterfaceObjectRef),
    pub file_name: fn(file: InterfaceObjectRef) -> ak::Utf16String,
}

static OPS: OnceLock<FileListOps> = OnceLock::new();

fn ops() -> &'static FileListOps {
    OPS.get()
        .expect("the bindings register the file list operations before any element exists")
}

/// Registers what the Rust bindings do with FileList and File objects, which each agent does as it starts, before any
/// element exists in it. All of them register the same operations, of which the first stay.
pub fn register_file_list_ops(ops: FileListOps) {
    OPS.get_or_init(|| ops);
}

/// The FileList of the selected files of `input`, if it has one.
fn selected_file_list(input: NodeRef) -> Option<InterfaceObjectRef> {
    // SAFETY: The input traces the extras, and only the functions here set the field, to a FileList.
    unsafe { input_extras(input)?.selected_files.interface_object() }
}

/// The Files in `list`, a FileList, which keeps them alive.
fn files_of_list(list: InterfaceObjectRef) -> impl Iterator<Item = InterfaceObjectRef> {
    (0..(ops().file_count)(list)).filter_map(move |index| (ops().file)(list, index))
}

/// The Files in the list of selected files of `input`, which keeps them alive.
/// https://html.spec.whatwg.org/multipage/input.html#concept-input-type-file-selected
pub(crate) fn selected_files(input: NodeRef) -> impl Iterator<Item = InterfaceObjectRef> {
    selected_file_list(input).into_iter().flat_map(files_of_list)
}

pub(crate) fn selected_file_count(input: NodeRef) -> u32 {
    selected_file_list(input).map_or(0, |list| (ops().file_count)(list))
}

pub(crate) fn first_selected_file_name(input: NodeRef) -> Option<ak::Utf16String> {
    let list = selected_file_list(input)?;
    (ops().file)(list, 0).map(|file| (ops().file_name)(file))
}

/// Empties the list of selected files of `input`, whose FileList object changes if script could have seen it.
pub(crate) fn empty_selected_files(input: NodeRef) {
    if let Some(extras) = input_extras(input)
        && extras.selected_files.get().is_some()
    {
        extras.selected_files.set((ops().create)().cell());
    }
}

/// Empties the list of selected files of `input`, which gets a new FileList object once something needs one.
pub(crate) fn clear_selected_files(input: NodeRef) {
    if let Some(extras) = input_extras(input) {
        extras.selected_files.clear();
    }
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-files
pub(crate) fn files(main_thread: &mut MainThread<'_>, input: NodeRef) -> Option<InterfaceObjectRef> {
    // On getting, if the IDL attribute applies, it must return a FileList object that represents the current selected
    // files. The same object must be returned until the list of selected files changes. If the IDL attribute does not
    // apply, then it must instead return null.
    if type_state(input) != INPUT_TYPE_STATE_FILE_UPLOAD {
        return None;
    }

    Some(selected_file_list(input).unwrap_or_else(|| {
        let list = (ops().create)();
        ensure_input_extras(main_thread, input).selected_files.set(list.cell());
        list
    }))
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-files
pub(crate) fn set_files(main_thread: &mut MainThread<'_>, input: NodeRef, files: Option<InterfaceObjectRef>) {
    // 1. If the IDL attribute does not apply or the given value is null, then return.
    if type_state(input) != INPUT_TYPE_STATE_FILE_UPLOAD {
        return;
    }
    let Some(files) = files else {
        return;
    };

    // 2. Replace the element's selected files with the given value.
    ensure_input_extras(main_thread, input).selected_files.set(files.cell());
    update_file_input_shadow_tree(main_thread, input);
}

/// Notes that the file picker of `input` closed.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_input_file_picker_closed(input: EntryNode<'_>) {
    let (_, input) = input.enter();
    set_is_open(input, false);
}

/// Runs the steps for the user dismissing the file picker of `input` without changing their selection.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_input_did_dismiss_file_picker(input: EntryNode<'_>) {
    let (mut main_thread, input) = input.enter();

    // https://html.spec.whatwg.org/multipage/input.html#show-the-picker,-if-applicable
    // 4. If the user dismissed the prompt without changing their selection, then queue an element task on the user
    //    interaction task source given element to fire an event named cancel at element, with the bubbles attribute
    //    initialized to true.
    queue_an_element_task(
        &mut main_thread,
        input,
        TaskSource::UserInteraction,
        |main_thread, input| {
            fire_an_event(main_thread, input, CANCEL, EVENT_INIT_BUBBLES);
        },
    );
}

/// https://html.spec.whatwg.org/multipage/input.html#update-the-file-selection
fn update_the_file_selection(
    main_thread: &mut MainThread<'_>,
    input: NodeRef,
    files: InterfaceObjectRef,
    append: bool,
) {
    // 1. Queue an element task on the user interaction task source given element and the following steps:
    // https://github.com/whatwg/html/issues/1080
    // INTEROP: Other engines perform these steps synchronously once the file picker closes.

    // 1. Update element's selected files so that it represents the user's selection.
    let multiple = has_attribute(as_element(main_thread, input), ak::fly_string_raw!("multiple"));
    match selected_file_list(input) {
        Some(list) if multiple && append => {
            for file in files_of_list(files) {
                (ops().add_file)(list, file);
            }
        }
        _ => ensure_input_extras(main_thread, input).selected_files.set(files.cell()),
    }

    update_file_input_shadow_tree(main_thread, input);

    // 2. Fire an event named input at the input element, with the bubbles and composed attributes initialized to true.
    fire_an_event(main_thread, input, INPUT, EVENT_INIT_BUBBLES | EVENT_INIT_COMPOSED);

    // 3. Fire an event named change at the input element, with the bubbles attribute initialized to true.
    fire_an_event(main_thread, input, CHANGE, EVENT_INIT_BUBBLES);
}

/// See [`update_the_file_selection`], where `files` is the FileList of the files that the user picked, which follow the
/// selected files of an element that takes multiple files if `append` is true, and replace them otherwise.
///
/// # Safety
///
/// `files` must be a live FileList.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_update_the_file_selection(
    input: EntryNode<'_>,
    files: NonNull<c_void>,
    append: bool,
) {
    let (mut main_thread, input) = input.enter();
    // SAFETY: Guaranteed by the caller.
    let files = unsafe { InterfaceObjectRef::from_cell(files) };
    update_the_file_selection(&mut main_thread, input, files, append);
}

/// Whether the label of `input` is elided in the middle of its line, which keeps the extension of the name of its one
/// selected file in view.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_input_should_apply_middle_ellipsis(input: EntryNode<'_>) -> bool {
    let (_, input) = input.enter();
    type_state(input) == INPUT_TYPE_STATE_FILE_UPLOAD && selected_file_count(input) <= 1
}
