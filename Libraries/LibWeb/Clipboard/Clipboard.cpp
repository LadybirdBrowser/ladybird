/*
 * Copyright (c) 2023-2025, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Page/Page.h>
#include <LibWebCommon/Clipboard/SystemClipboard.h>

namespace Web::Clipboard {

// Mirrors NativeFileBytes in Bindings/Rust/src/html/drag_data_store.rs, which takes over the buffer.
struct NativeFileBytes {
    ByteBuffer* owner;
    u8 const* data;
    size_t length;
};

struct SystemClipboardRepresentationABI {
    ReadonlyBytes name;
    ReadonlyBytes data;
};

extern "C" {
// Called by Bindings/Rust/src/clipboard/clipboard.rs. The steps get null if the window may not read the system clipboard.
bool web_clipboard_system_clipboard_data_being_pasted(HTML::Window*, void* data, void (*on_item)(void*), void (*on_representation)(void*, ReadonlyBytes, ReadonlyBytes));
void web_clipboard_request_system_clipboard_data(HTML::Window*, GC::Cell* request, void (*steps)(GC::Cell*, Vector<SystemClipboardItem> const*));
void web_clipboard_for_each_system_clipboard_item(Vector<SystemClipboardItem> const*, void* data, void (*on_item)(void*), void (*on_representation)(void*, ReadonlyBytes, ReadonlyBytes));
void web_clipboard_insert_clipboard_item(HTML::Window*, ReadonlySpan<SystemClipboardRepresentationABI>, ReadonlyBytes presentation_style);
bool web_clipboard_access_granted_by_embedder(HTML::Window*, bool write);

// Called by Bindings/Rust/src/clipboard/clipboard_actions.rs.
void web_clipboard_for_each_representation_to_paste(Vector<SystemClipboardItem>*, void const* store, void (*on_data)(void const*, ReadonlyBytes name, ReadonlyBytes data), void (*on_file)(void const*, ReadonlyBytes name, NativeFileBytes, FlatPtr file_name));
Vector<SystemClipboardItem> const* web_clipboard_set_system_clipboard_data_being_pasted(HTML::Window*, Vector<SystemClipboardItem> const*);
}

void web_clipboard_for_each_representation_to_paste(Vector<SystemClipboardItem>* system_clipboard_data, void const* store, void (*on_data)(void const*, ReadonlyBytes, ReadonlyBytes), void (*on_file)(void const*, ReadonlyBytes, NativeFileBytes, FlatPtr))
{
    if (system_clipboard_data->is_empty())
        return;
    for (auto& representation : system_clipboard_data->first().system_clipboard_representations) {
        representation.data.visit(
            [&](ByteString const& data) {
                on_data(store, representation.name.bytes(), data.bytes());
            },
            [&](HTML::SelectedFile& file) {
                auto contents = file.take_contents();
                if (contents.is_error()) {
                    warnln("Unable to read clipboard file {}: {}", file.name(), contents.error());
                    return;
                }
                auto* owner = new ByteBuffer(contents.release_value());
                on_file(store, representation.name.bytes(), { owner, owner->data(), owner->size() }, file.name().raw_identity());
            });
    }
}

Vector<SystemClipboardItem> const* web_clipboard_set_system_clipboard_data_being_pasted(HTML::Window* window, Vector<SystemClipboardItem> const* system_clipboard_data)
{
    auto const* previous = window->system_clipboard_data_being_pasted();
    window->set_system_clipboard_data_being_pasted(system_clipboard_data);
    return previous;
}

void web_clipboard_for_each_system_clipboard_item(Vector<SystemClipboardItem> const* system_clipboard_data, void* data, void (*on_item)(void*), void (*on_representation)(void*, ReadonlyBytes, ReadonlyBytes))
{
    for (auto const& system_clipboard_item : *system_clipboard_data) {
        on_item(data);
        for (auto const& system_clipboard_representation : system_clipboard_item.system_clipboard_representations) {
            // AD-HOC: We do not expose file-backed clipboard entries to scripts.
            auto const* representation_data = system_clipboard_representation.data.get_pointer<ByteString>();
            if (!representation_data)
                continue;
            on_representation(data, system_clipboard_representation.name.bytes(), representation_data->bytes());
        }
    }
}

bool web_clipboard_system_clipboard_data_being_pasted(HTML::Window* window, void* data, void (*on_item)(void*), void (*on_representation)(void*, ReadonlyBytes, ReadonlyBytes))
{
    auto const* system_clipboard_data = window->system_clipboard_data_being_pasted();
    if (!system_clipboard_data)
        return false;
    web_clipboard_for_each_system_clipboard_item(system_clipboard_data, data, on_item, on_representation);
    return true;
}

void web_clipboard_request_system_clipboard_data(HTML::Window* window, GC::Cell* request, void (*steps)(GC::Cell*, Vector<SystemClipboardItem> const*))
{
    auto& document = window->associated_document();
    document.page().client().page_did_request_clipboard_entries(document.id(), GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *request }, steps), [](auto& request, auto& steps, Optional<Vector<SystemClipboardItem>> data) {
        steps(request.ptr(), data.has_value() ? &data.value() : nullptr);
    }));
}

void web_clipboard_insert_clipboard_item(HTML::Window* window, ReadonlySpan<SystemClipboardRepresentationABI> representations, ReadonlyBytes presentation_style)
{
    Vector<SystemClipboardRepresentation> system_clipboard_representations;
    system_clipboard_representations.ensure_capacity(representations.size());
    for (auto const& representation : representations)
        system_clipboard_representations.empend(MUST(String::from_utf8(StringView { representation.name })), ByteString { representation.data });

    window->page().client().page_did_insert_clipboard_item({ move(system_clipboard_representations) }, StringView { presentation_style }, window->associated_document().id());
}

bool web_clipboard_access_granted_by_embedder(HTML::Window* window, bool write)
{
    auto access = window->associated_document().clipboard_access_granted_by_embedder();
    return write ? access.write : access.read;
}

}
