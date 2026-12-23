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

use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::ptr::NonNull;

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
use crate::html::input_state::set_is_open;
use crate::stage::MainThread;

/// What the Rust bindings do with the FileList and File objects, whose cells the pointers are.
pub struct FileListOps {
    /// A new FileList with no files.
    pub create: fn() -> NonNull<c_void>,
    pub file_count: unsafe fn(list: NonNull<c_void>) -> u32,
    /// The file at an index of the list, which keeps it alive.
    pub file: unsafe fn(list: NonNull<c_void>, index: u32) -> Option<NonNull<c_void>>,
    pub add_file: unsafe fn(list: NonNull<c_void>, file: NonNull<c_void>),
    pub file_name: unsafe fn(file: NonNull<c_void>) -> ak::Utf16String,
}

/// The registered operations, which the Rust bindings set once, before any element exists, and never change after that.
#[repr(transparent)]
struct RegisteredOps(UnsafeCell<Option<&'static FileListOps>>);

// SAFETY: The table is set once, before any element exists, and only the main thread, which runs the steps of every
//         element, reads it.
unsafe impl Sync for RegisteredOps {}

static OPS: RegisteredOps = RegisteredOps(UnsafeCell::new(None));

fn ops() -> &'static FileListOps {
    // SAFETY: Nothing writes the table after the first element exists, see RegisteredOps.
    unsafe { *OPS.0.get() }.expect("the file list operations are registered before any element exists")
}

/// Registers what the Rust bindings do with FileList and File objects.
///
/// # Safety
///
/// No element may exist yet, and the call must be made on the main thread, before any other thread starts.
pub unsafe fn register_file_list_ops(table: &'static FileListOps) {
    // SAFETY: Guaranteed by the caller.
    unsafe { *OPS.0.get() = Some(table) };
}

fn selected_file_list(input: NodeRef) -> Option<NonNull<c_void>> {
    input_extras(input)?.selected_files.get()
}

/// The cells of the Files in `list`, which keeps them alive.
///
/// # Safety
///
/// `list` must be the cell of a live FileList.
unsafe fn files_of_list(list: NonNull<c_void>) -> Vec<NonNull<c_void>> {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        (0..(ops().file_count)(list))
            .filter_map(|index| (ops().file)(list, index))
            .collect()
    }
}

/// The cells of the Files in the list of selected files of `input`, which keeps them alive.
/// https://html.spec.whatwg.org/multipage/input.html#concept-input-type-file-selected
pub(crate) fn selected_files(input: NodeRef) -> Vec<NonNull<c_void>> {
    // SAFETY: The element keeps its list alive.
    selected_file_list(input).map_or_else(Vec::new, |list| unsafe { files_of_list(list) })
}

pub(crate) fn selected_file_count(input: NodeRef) -> u32 {
    // SAFETY: The element keeps its list alive.
    selected_file_list(input).map_or(0, |list| unsafe { (ops().file_count)(list) })
}

pub(crate) fn first_selected_file_name(input: NodeRef) -> Option<ak::Utf16String> {
    let list = selected_file_list(input)?;
    // SAFETY: The element keeps its list alive, and the list its files.
    unsafe { (ops().file)(list, 0).map(|file| (ops().file_name)(file)) }
}

/// Empties the list of selected files of `input`, whose FileList object changes if script could have seen it.
pub(crate) fn empty_selected_files(input: NodeRef) {
    if let Some(extras) = input_extras(input)
        && extras.selected_files.get().is_some()
    {
        extras.selected_files.set((ops().create)());
    }
}

/// Empties the list of selected files of `input`, which gets a new FileList object once something needs one.
pub(crate) fn clear_selected_files(input: NodeRef) {
    if let Some(extras) = input_extras(input) {
        extras.selected_files.clear();
    }
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-files
pub(crate) fn files(main_thread: &mut MainThread<'_>, input: NodeRef) -> Option<NonNull<c_void>> {
    // On getting, if the IDL attribute applies, it must return a FileList object that represents the current selected
    // files. The same object must be returned until the list of selected files changes. If the IDL attribute does not
    // apply, then it must instead return null.
    if type_state(input) != INPUT_TYPE_STATE_FILE_UPLOAD {
        return None;
    }

    let selected_files = &ensure_input_extras(main_thread, input).selected_files;
    if selected_files.get().is_none() {
        selected_files.set((ops().create)());
    }
    selected_files.get()
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-files
pub(crate) fn set_files(main_thread: &mut MainThread<'_>, input: NodeRef, files: Option<NonNull<c_void>>) {
    // 1. If the IDL attribute does not apply or the given value is null, then return.
    if type_state(input) != INPUT_TYPE_STATE_FILE_UPLOAD {
        return;
    }
    let Some(files) = files else {
        return;
    };

    // 2. Replace the element's selected files with the given value.
    ensure_input_extras(main_thread, input).selected_files.set(files);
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
fn update_the_file_selection(main_thread: &mut MainThread<'_>, input: NodeRef, files: NonNull<c_void>, append: bool) {
    // 1. Queue an element task on the user interaction task source given element and the following steps:
    // https://github.com/whatwg/html/issues/1080
    // INTEROP: Other engines perform these steps synchronously once the file picker closes.

    // 1. Update element's selected files so that it represents the user's selection.
    let multiple = has_attribute(as_element(main_thread, input), ak::fly_string_raw!("multiple"));
    let selected_files = &ensure_input_extras(main_thread, input).selected_files;
    match selected_files.get() {
        Some(list) if multiple && append => {
            // SAFETY: The element keeps its list alive, and the caller the new files.
            unsafe {
                for file in files_of_list(files) {
                    (ops().add_file)(list, file);
                }
            }
        }
        _ => selected_files.set(files),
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
/// `input` must be a live input element, `files` a live FileList, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_update_the_file_selection(
    input: EntryNode<'_>,
    files: NonNull<c_void>,
    append: bool,
) {
    let (mut main_thread, input) = input.enter();
    update_the_file_selection(&mut main_thread, input, files, append);
}

/// Whether the label of `input` is elided in the middle of its line, which keeps the extension of the name of its one
/// selected file in view.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_input_should_apply_middle_ellipsis(input: EntryNode<'_>) -> bool {
    let (_, input) = input.enter();
    type_state(input) == INPUT_TYPE_STATE_FILE_UPLOAD && selected_file_count(input) <= 1
}
