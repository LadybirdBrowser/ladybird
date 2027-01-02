/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The clipboard events of the clipboard actions, https://w3c.github.io/clipboard-apis/#clipboard-actions, and the paste
//! action from the point where the content to paste is in hand. html/key_input.rs of libweb_rust performs the copy and
//! cut actions, and calls in here for their events.

use libweb_rust::dom::bindings::ScriptHook;
use std::rc::Rc;

use ak::base64;
use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Root, Utf16View, Vm};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::html::key_input::{self, ClipboardAction, EventResult, PasteMode, UserKeyPressOrPaste};
use libweb_rust::html::key_input_hooks::ClipboardHooks;
use libwebcommon_rust::html::serialization_records::{
    DecodeError, DecodedString, RecordDecoder, RecordEncoder, SerializationType,
};
use libwebcommon_rust::infra::strings::normalize_newlines;

use crate::bindings::global_object::CppWindow;
use crate::bindings::world::on_main_thread;
use crate::clipboard::clipboard::{
    SystemClipboardRepresentation, insert_system_clipboard_item, items_readable_by_scripts,
};
use crate::clipboard::clipboard_event::ClipboardEvent;
use crate::clipboard::system_clipboard::{Data, Item, Representation};
use crate::dom::document::{CppDocument, document_of};
use crate::dom::event::EventInit;
use crate::dom::event_target;
use crate::html::data_transfer::DataTransfer;
use crate::html::drag_data_store::{DragDataStore, FileBytes, Mode};
use crate::html::selected_file::SelectedFile;
use crate::page::editing_commands::{self, web_page_update_input_method_state};
use crate::page::state::{PageState, PageStateRef};

/// https://w3c.github.io/clipboard-apis/#fire-a-clipboard-event
fn fire_a_clipboard_event(target: &NodeCell, event_name: &str, store: &Rc<DragDataStore>) -> bool {
    let vm = Vm::of_this_thread();
    let event_init = EventInit {
        bubbles: true,
        cancelable: true,
        composed: true,
    };
    let event = ClipboardEvent::create(
        vm,
        &Utf16String::from_utf8(event_name),
        &event_init,
        Some(DataTransfer::create(vm, store.clone())),
    );
    event_target::dispatch(vm, dom_bindings::event_target_of_node(target), event.into())
}

pub(crate) const HOOKS: ClipboardHooks = ClipboardHooks {
    fire_copy_or_cut_event: ScriptHook::new(fire_copy_or_cut_event),
    write_selected_contents,
    copy_text: |document, text| {
        let document = document_of(Vm::of_this_thread(), document);
        copy_as_user(PageState::of_document(&document), "text/plain", text.into_bytes());
    },
    request_paste,
    update_primary_selection: ScriptHook::new(editing_commands::update_primary_selection),
};

/// Has the system clipboard hold the data, which the user copies, not the page, so the copy is not attributed to it.
fn copy_as_user(page: PageStateRef, name: &str, data: Vec<u8>) {
    let representations = vec![Representation::of_bytes(name, data)];
    page.client
        .did_insert_clipboard_item(representations, "unspecified", None);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_copy_png_image(page: PageStateRef, png: ak::Span<'_, u8>) {
    copy_as_user(page, "image/png", png.as_slice().to_vec());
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
    (0..decoder.decode_u64()?)
        .map(|_| {
            let type_string = match decoder.decode_utf16_string()? {
                DecodedString::Latin1(bytes) => Utf16FlyString::from_latin1(bytes),
                string => Utf16FlyString::from_utf16_string(&Utf16String::from(string)),
            };
            let data = Utf16String::from(decoder.decode_utf16_string()?);
            Ok((type_string, data))
        })
        .collect()
}

fn write_selected_contents(document: &NodeCell, html: &Utf16String, text: &Utf16String) {
    let window = document_of(Vm::of_this_thread(), document)
        .window()
        .expect("a fully active document has a window");
    let representations: Vec<_> = [("text/html", html), ("text/plain", text)]
        .into_iter()
        .filter(|(_, data)| !data.is_empty())
        .map(|(name, data)| representation(name, data))
        .collect();
    insert_system_clipboard_item(&window, representations, "unspecified");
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
        insert_system_clipboard_item(window, representations, "unspecified");
    }
}

fn fire_copy_or_cut_event(
    target: &NodeCell,
    document: &NodeCell,
    action: ClipboardAction,
    may_access_clipboard: bool,
) -> bool {
    let document = document_of(Vm::of_this_thread(), document);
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

fn add_data_to_paste(store: &DragDataStore, essence: &str, data: &[u8]) {
    let type_string = Utf16FlyString::from_utf8(essence);
    match essence {
        "text/plain" | "text/html" => {
            let text = String::from_utf8_lossy(data);
            store.add_text(type_string, Utf16String::from_utf8(&text));
        }
        // AD-HOC: The spec doesn't say what to do here, but other engines add a file named image.png for any PNG
        //         inserted via navigator.clipboard. Note that only PNG images are supported via that API.
        "image/png" => {
            let data = FileBytes::Rust(data.to_vec());
            store.add_file_data(type_string, data, Utf16String::from_utf8("image.png"), None);
        }
        WEB_CUSTOM_DATA_FORMAT => {
            for (type_string, data) in decode_web_custom_data(data).unwrap_or_default() {
                store.add_text(type_string, data);
            }
        }
        _ => {}
    }
}

fn add_file_to_paste(store: &DragDataStore, essence: &str, file: SelectedFile) {
    let name = Utf16String::from(file.name);
    match file.file_or_contents.read() {
        Ok(contents) => {
            let type_string = Utf16FlyString::from_utf8(essence);
            store.add_file_data(type_string, FileBytes::Rust(contents), name, None);
        }
        Err(error) => ak::warnln!("Unable to read clipboard file {}: {error}", name.to_utf8()),
    }
}

/// Adds the contents of the system clipboard to the store, which are those of its first item.
fn add_system_clipboard_data_to_paste(store: &DragDataStore, items: &mut [Item]) {
    let Some(item) = items.first_mut() else {
        return;
    };
    for representation in core::mem::take(&mut item.system_clipboard_representations) {
        let essence = representation.essence_of_name();
        match (representation.data, essence) {
            (Data::File(file), Some(essence)) => add_file_to_paste(store, &essence, file),
            (Data::File(_), None) => {}
            (Data::Bytes(data), essence) => {
                if let Some(essence) = essence {
                    add_data_to_paste(store, &essence, &data.0);
                }
                item.system_clipboard_representations.push(Representation {
                    name: representation.name,
                    data: Data::Bytes(data),
                });
            }
        }
    }
}

/// The most suitable content of the store to insert, as text and as HTML.
fn content_to_insert(store: &DragDataStore) -> (Utf16String, Option<Utf16String>) {
    let mut plain_text = Utf16String::default();
    let mut html = None;
    for index in 0..store.len() {
        let (is_file, type_string, data) = store.item(index);
        let mime_type = Utf16View::of_fly_string(&type_string);
        if mime_type == "text/html" {
            html = Some(data);
        } else if mime_type == "text/plain" {
            plain_text = data;
        } else if is_file && mime_type.starts_with(Utf16View::Ascii(b"image/")) {
            let prefix = format!("<img src=\"data:{};base64,", mime_type.to_utf8());
            html = store.with_file_data(index, |data| {
                base64::encode_with_affixes(&prefix, data, "\" />", libjs_rust::api::max_js_string_length())
            });
        }
    }
    (plain_text, html)
}

// https://w3c.github.io/clipboard-apis/#paste-action
fn request_paste(document: &NodeCell, mode: PasteMode) -> EventResult {
    let vm = Vm::of_this_thread();
    let document = document_of(vm, document);
    if !document.is_fully_active() {
        return EventResult::Dropped;
    }

    // NB: The system clipboard lives in the UI process. So, retrieve its contents first — and run the rest of the paste
    //     action once the contents arrive.
    let client = PageState::of_document(&document).client.clone();
    let document = Root::new(vm, document);
    client.request_clipboard_entries_for_paste(move |items| {
        let mut items = items.unwrap_or_default();
        if mode == PasteMode::PlainTextOnly {
            items.iter_mut().for_each(Item::keep_plain_text_only);
        }
        let navigable = document.get().navigable();
        if let Some(document) = navigable.and_then(|navigable| navigable.active_document()) {
            paste(&document, ContentToPaste::SystemClipboard(items));
        }
    });
    EventResult::Handled
}

pub(crate) enum ContentToPaste {
    SystemClipboard(Vec<Item>),
    /// What the UI process pastes in place of the system clipboard.
    Text(Utf16String),
}

/// The paste action from the point where the content to paste is in hand: the system clipboard's contents, which async
/// retrieval of them above or the UI process with its own Paste command hands over, or some text. Runs script.
/// https://w3c.github.io/clipboard-apis/#paste-action
pub(crate) fn paste(document: &CppDocument, content: ContentToPaste) {
    if !document.is_fully_active() {
        return;
    }
    perform_paste_action(document, content);

    // The trigger starting a paste can finish before the paste action does — so any input-method state pushed to the UI
    // when the trigger finishes carries the state from before the paste. Push fresh state here — where every paste
    // completes. This also covers a canceled paste event — since the page's paste handler may itself have edited the
    // document.
    web_page_update_input_method_state(PageState::of_document(document));
}

fn perform_paste_action(document: &CppDocument, content: ContentToPaste) {
    let vm = Vm::of_this_thread();
    // NB: Only the user pastes, with a key or the UI's Paste command, so an edit the page makes in response is theirs.
    let _user_paste = UserKeyPressOrPaste::new();
    let window = document.window().expect("a fully active document has a window");
    let handler = key_input::event_handler_of_document(on_main_thread(vm), document.cell());

    let store = DragDataStore::create();
    let system_clipboard_data = match content {
        ContentToPaste::SystemClipboard(mut items) => {
            add_system_clipboard_data_to_paste(&store, &mut items);
            Some(items_readable_by_scripts(items).into())
        }
        ContentToPaste::Text(text) => {
            store.add_text(Utf16FlyString::from_utf8("text/plain"), text);
            None
        }
    };
    store.set_mode(Mode::ReadOnly);

    // NB: Pasting the system clipboard is the user's interaction with the user agent's "Paste" control, so script
    //     running as a result of the paste event may read the data being pasted. A paste of handed-over content lets
    //     the page see only that content.
    let window = window.state();
    let data_being_pasted = window.replace_system_clipboard_data_being_pasted(system_clipboard_data);

    // 2. Fire a clipboard event named paste.
    let event_was_not_canceled = key_input::clipboard_event_target_of_document(on_main_thread(vm), document.cell())
        .is_none_or(|target| {
            // SAFETY: The target is live, and the conservative scan finds it on the stack.
            fire_a_clipboard_event(unsafe { target.as_ref() }, "paste", &store)
        });
    window.replace_system_clipboard_data_being_pasted(data_being_pasted);
    store.set_mode(Mode::Protected);

    // 3. If the event was not canceled, then: if there is a selection or cursor in an editable context where
    //    pasting is enabled, insert the most suitable content found on the clipboard, if any, into the context.
    if !event_was_not_canceled {
        return;
    }
    let (plain_text, html) = content_to_insert(&store);
    if html.is_none() && plain_text.is_empty() {
        return;
    }
    // Clipboard text can contain CRLF or lone CR line breaks (e.g. from the system clipboard); normalize them to
    // newlines like other browsers, so that no raw carriage returns end up in the document.
    let plain_text = normalize_newlines(&plain_text.to_utf16());
    key_input::insert_pasted_content(on_main_thread(vm), handler, &plain_text, html.as_ref());
}
