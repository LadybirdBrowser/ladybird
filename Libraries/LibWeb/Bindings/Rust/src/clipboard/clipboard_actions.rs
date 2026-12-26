/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The clipboard events of the clipboard actions, https://w3c.github.io/clipboard-apis/#clipboard-actions, and the paste
//! action from the point where the content to paste is in hand. html/key_input.rs of libweb_rust performs the copy and
//! cut actions, and calls in here for their events.

use core::ffi::c_void;
use std::rc::Rc;

use ak::{Base64Alphabet, Utf16FlyString, Utf16String, encode_base64};
use libjs_rust::api::{Utf16View, Vm};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::bindings::OnMainThreadByContract;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::html::key_input::{self, ClipboardAction, EventHandlerRef, EventResult, UserKeyPressOrPaste};
use libwebcommon_rust::html::serialization_records::{
    DecodeError, DecodedString, RecordDecoder, RecordEncoder, SerializationType,
};
use libwebcommon_rust::infra::strings::normalize_newlines;
use libwebcommon_rust::mime_sniff::mime_type::MimeType;

use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::event_target::current_high_resolution_time_of_node_document;
use crate::bindings::global_object::CppWindow;
use crate::bindings::lent_string::LentUtf16String;
use crate::clipboard::clipboard::{SystemClipboardRepresentation, insert_system_clipboard_item};
use crate::clipboard::clipboard_event::ClipboardEvent;
use crate::dom::document::CppDocument;
use crate::dom::event::EventInit;
use crate::dom::event_target;
use crate::html::data_transfer::DataTransfer;
use crate::html::drag_data_store::{DragDataStore, FileBytes, Mode, NativeFileBytes};

unsafe extern "C" {
    /// Calls back with each representation of the first item of the data, a Vector<SystemClipboardItem>: its name and
    /// its bytes, or for a file the user copied, whose bytes and name are handed over, its name and the file.
    fn web_clipboard_for_each_representation_to_paste(
        system_clipboard_data: *mut c_void,
        store: *const c_void,
        on_data: unsafe extern "C" fn(*const c_void, ak::Span<'_, u8>, ak::Span<'_, u8>),
        on_file: unsafe extern "C" fn(*const c_void, ak::Span<'_, u8>, NativeFileBytes, LentUtf16String<'_>),
    );
}

/// https://w3c.github.io/clipboard-apis/#fire-a-clipboard-event
fn fire_a_clipboard_event(target: &NodeCell, event_name: &str, store: &Rc<DragDataStore>) -> bool {
    let vm = Vm::of_this_thread();
    let time_stamp = current_high_resolution_time_of_node_document(target);
    let event_init = EventInit {
        bubbles: true,
        cancelable: true,
        composed: true,
    };
    let event = ClipboardEvent::create(
        vm,
        time_stamp,
        &Utf16String::from_utf8(event_name),
        &event_init,
        Some(DataTransfer::create(vm, store.clone())),
    );
    event_target::dispatch(vm, dom_bindings::event_target_of_node(target), event.into())
}

/// Whether script may write to the clipboard, which it may do while its window has transient activation.
///
/// # Safety
///
/// The call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_clipboard_script_may_access_clipboard(
    document: &LentCppCell<cpp_class::Document>,
) -> bool {
    CppDocument::from_lent(document)
        .window()
        .is_some_and(|window| window.has_transient_activation())
}

fn representation(name: &str, data: &Utf16String) -> SystemClipboardRepresentation {
    SystemClipboardRepresentation {
        name: name.to_owned(),
        data: String::from_utf16_lossy(&data.to_utf16()).into_bytes(),
    }
}

/// Clipboard::web_custom_data_format of LibWebCommon/Clipboard/SystemClipboard.h.
const WEB_CUSTOM_DATA_FORMAT: &str = "application/x-ladybird-web-custom-data";

fn encode_web_custom_data(items: &[(Utf16FlyString, Utf16String)]) -> Vec<u8> {
    let mut encoder = RecordEncoder::new(SerializationType::Storage);
    encoder.encode_u64(items.len() as u64);
    for (type_string, data) in items {
        encoder.encode_utf16_string(type_string.as_units());
        encoder.encode_utf16_string(data.as_units());
    }
    encoder.into_bytes()
}

// NB: A platform can hand clipboard data over with bytes after its end, so what follows the last item is ignored.
fn decode_web_custom_data(bytes: &[u8]) -> Result<Vec<(Utf16FlyString, Utf16String)>, DecodeError> {
    let decoder = RecordDecoder::new(SerializationType::Storage, bytes)?;
    let decode_string = || -> Result<Utf16String, DecodeError> {
        Ok(match decoder.decode_utf16_string()? {
            DecodedString::Latin1(characters) => Utf16String::from_latin1(characters),
            DecodedString::Utf16(code_units) => Utf16String::from_utf16(&code_units),
        })
    };
    (0..decoder.decode_u64()?)
        .map(|_| Ok((Utf16FlyString::from_utf16_string(&decode_string()?), decode_string()?)))
        .collect()
}

/// Writes what is selected in the document, which is fully active, to the clipboard, as markup and as text, each unless
/// it is empty.
///
/// # Safety
///
/// The call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_clipboard_write_selected_contents(
    document: &LentCppCell<cpp_class::Document>,
    html: LentUtf16String<'_>,
    text: LentUtf16String<'_>,
) {
    let window = CppDocument::from_lent(document)
        .window()
        .expect("a fully active document has a window");
    let representations: Vec<_> = [
        ("text/html", html.to_utf16_string()),
        ("text/plain", text.to_utf16_string()),
    ]
    .into_iter()
    .filter(|(_, data)| !data.is_empty())
    .map(|(name, data)| representation(name, &data))
    .collect();
    insert_system_clipboard_item(&window, &representations, "unspecified");
}

/// https://w3c.github.io/clipboard-apis/#write-content-to-the-clipboard
fn write_content_to_the_clipboard(window: &CppWindow, store: &DragDataStore) {
    let mut representations = Vec::new();
    let mut web_custom_data = Vec::new();

    // 1. If the items list is not empty, then
    //     1. Clear the clipboard
    //     NB: The representations replace all that the system clipboard holds.
    //     2. For each part in the list,
    for index in 0..store.len() {
        let (is_file, type_string, data) = store.item(index);
        if is_file {
            continue;
        }
        let well_known_name = ["text/plain", "text/html"]
            .into_iter()
            .find(|name| Utf16View::of_fly_string(&type_string) == *name);
        match well_known_name {
            // 1. If data type is text/plain, then
            // 2. Else, if data is of a type listed in the mandatory data types list, then
            //     1. Place part on clipboard with the appropriate OS clipboard format description
            Some(name) => representations.push(representation(name, &data)),
            // 3. Else
            //     1. This is left to the implementation...
            // INTEROP: A paste event gets the data back under the same type, while other applications and
            //          navigator.clipboard don't see it.
            None => web_custom_data.push((type_string, data)),
        }
    }
    if !web_custom_data.is_empty() {
        representations.push(SystemClipboardRepresentation {
            name: WEB_CUSTOM_DATA_FORMAT.to_owned(),
            data: encode_web_custom_data(&web_custom_data),
        });
    }
    if !representations.is_empty() {
        insert_system_clipboard_item(window, &representations, "unspecified");
    }
}

/// Fires the event of the copy or cut action at `target`, a node of `document`. Where the event is canceled, the script
/// may access the clipboard, and the document is still fully active, writes the content that the listeners left to the
/// clipboard. Answers whether the event was not canceled.
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread. Runs script.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_clipboard_fire_copy_or_cut_event(
    target: &NodeCell,
    document: &LentCppCell<cpp_class::Document>,
    action: ClipboardAction,
    may_access_clipboard: bool,
) -> bool {
    let document = CppDocument::from_lent(document);
    let store = DragDataStore::create();
    store.set_mode(Mode::ReadWrite);
    let event_name = match action {
        ClipboardAction::Copy => "copy",
        ClipboardAction::Cut => "cut",
    };
    let event_was_not_canceled = fire_a_clipboard_event(target, event_name, &store);
    store.set_mode(Mode::Protected);

    if !event_was_not_canceled
        && may_access_clipboard
        && document.is_fully_active()
        && let Some(window) = document.window()
    {
        write_content_to_the_clipboard(&window, &store);
    }
    event_was_not_canceled
}

/// The essence of the MIME type that a representation of the system clipboard is named after, if it is named after one.
fn essence_of_name(name: ak::Span<'_, u8>) -> Option<String> {
    let name: Vec<char> = String::from_utf8_lossy(name.as_slice()).chars().collect();
    let mime_type = MimeType::parse(&name)?;
    Some(format!("{}/{}", mime_type.type_(), mime_type.subtype()))
}

unsafe extern "C" fn add_data_to_paste(store: *const c_void, name: ak::Span<'_, u8>, data: ak::Span<'_, u8>) {
    // SAFETY: LibWeb passes the store of the paste on.
    let store = unsafe { &*store.cast::<DragDataStore>() };
    let Some(essence) = essence_of_name(name) else {
        return;
    };
    let type_string = Utf16FlyString::from_utf8(&essence);
    match essence.as_str() {
        "text/plain" | "text/html" => {
            let text = String::from_utf8_lossy(data.as_slice());
            store.add_text(type_string, Utf16String::from_utf8(&text));
        }
        // AD-HOC: The spec doesn't say what to do here, but other engines add a file named image.png for any PNG
        //         inserted via navigator.clipboard. Note that only PNG images are supported via that API.
        "image/png" => {
            let data = FileBytes::Rust(data.as_slice().to_vec());
            store.add_file_data(type_string, data, Utf16String::from_utf8("image.png"), None);
        }
        WEB_CUSTOM_DATA_FORMAT => {
            for (type_string, data) in decode_web_custom_data(data.as_slice()).unwrap_or_default() {
                store.add_text(type_string, data);
            }
        }
        _ => {}
    }
}

unsafe extern "C" fn add_file_to_paste(
    store: *const c_void,
    name: ak::Span<'_, u8>,
    contents: NativeFileBytes,
    file_name: LentUtf16String<'_>,
) {
    // SAFETY: LibWeb passes the store of the paste on.
    let store = unsafe { &*store.cast::<DragDataStore>() };
    if let Some(essence) = essence_of_name(name) {
        store.add_file_data(
            Utf16FlyString::from_utf8(&essence),
            FileBytes::Native(contents),
            file_name.to_utf16_string(),
            None,
        );
    }
}

/// The most suitable content of the store to insert, as text and as HTML.
fn content_to_insert(store: &DragDataStore) -> (Utf16String, Option<Utf16String>) {
    let mut plain_text = Utf16String::default();
    let mut html = None;
    for index in 0..store.len() {
        let (is_file, type_string, data) = store.item(index);
        match String::from_utf16_lossy(&Utf16String::from(&type_string).to_utf16()).as_str() {
            "text/html" => html = Some(data),
            "text/plain" => plain_text = data,
            image_type if is_file && image_type.starts_with("image/") => {
                let base64 = store.with_file_data(index, |data| encode_base64(data, Base64Alphabet::Base64, false));
                let base64 = String::from_utf16_lossy(&base64.to_utf16());
                html = Some(Utf16String::from_utf8(&format!(
                    "<img src=\"data:{image_type};base64,{base64}\" />"
                )));
            }
            _ => {}
        }
    }
    (plain_text, html)
}

/// The paste action of the event handler `handler` in `document`, the fully active document of its navigable, from the
/// point where the content to paste is in hand: the contents of the system clipboard, a Vector<SystemClipboardItem>, or
/// where that is null, `text`, which the UI process pastes in their place.
/// https://w3c.github.io/clipboard-apis/#paste-action
///
/// # Safety
///
/// The handler and the document must be live, the system clipboard's contents must outlive the call, and the call must
/// be made on the main thread. Runs script.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_clipboard_perform_paste_action(
    handler: EventHandlerRef,
    document: &LentCppCell<cpp_class::Document>,
    system_clipboard_data: *mut c_void,
    text: LentUtf16String<'_>,
) -> EventResult {
    // SAFETY: Guaranteed by the caller.
    let on_main_thread = || unsafe { OnMainThreadByContract::new() };
    // NB: Only the user pastes, with a key or the UI's Paste command, so an edit the page makes in response is theirs.
    let _user_paste = UserKeyPressOrPaste::new();
    let document = CppDocument::from_lent(document);
    let window = document.window().expect("a fully active document has a window");

    let store = DragDataStore::create();
    if system_clipboard_data.is_null() {
        store.add_text(Utf16FlyString::from_utf8("text/plain"), text.to_utf16_string());
    } else {
        // SAFETY: Guaranteed by the caller.
        unsafe {
            web_clipboard_for_each_representation_to_paste(
                system_clipboard_data,
                Rc::as_ptr(&store).cast(),
                add_data_to_paste,
                add_file_to_paste,
            );
        }
    }
    store.set_mode(Mode::ReadOnly);

    // NB: Pasting the system clipboard is the user's interaction with the user agent's "Paste" control, so script
    //     running as a result of the paste event may read the data being pasted. A paste of handed-over content lets
    //     the page see only that content.
    let window = window.state();
    let data_being_pasted = window.replace_system_clipboard_data_being_pasted(system_clipboard_data);

    // 2. Fire a clipboard event named paste.
    let event_was_not_canceled = key_input::clipboard_event_target_of_document(on_main_thread(), document.cell())
        .is_none_or(|target| {
            // SAFETY: The target is live, and the conservative scan finds it on the stack.
            fire_a_clipboard_event(unsafe { target.as_ref() }, "paste", &store)
        });
    window.replace_system_clipboard_data_being_pasted(data_being_pasted);
    store.set_mode(Mode::Protected);

    // 3. If the event was not canceled, then: if there is a selection or cursor in an editable context where
    //    pasting is enabled, insert the most suitable content found on the clipboard, if any, into the context.
    if !event_was_not_canceled {
        return EventResult::Handled;
    }
    let (plain_text, html) = content_to_insert(&store);
    if html.is_none() && plain_text.is_empty() {
        return EventResult::Handled;
    }
    // Clipboard text can contain CRLF or lone CR line breaks (e.g. from the system clipboard); normalize them to
    // newlines like other browsers, so that no raw carriage returns end up in the document.
    let plain_text = normalize_newlines(&plain_text.to_utf16());
    key_input::insert_pasted_content(on_main_thread(), handler, &plain_text, html.as_ref())
}
