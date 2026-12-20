/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2024-2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Function.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibURL/RustIntegration.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/PrincipalHostDefined.h>
#include <LibWeb/HTML/BroadcastChannel.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/StructuredSerialize.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>
#include <LibWeb/Page/Page.h>
#include <LibWebCommon/HTML/BroadcastChannelMessage.h>

// What the Rust implementation of BroadcastChannel asks of LibWeb's C++ code, declared on the Rust side in
// Libraries/LibWeb/Bindings/Rust/src/html/broadcast_channel.rs.

namespace Web::HTML {

extern "C" {

void web_html_broadcast_channel_post_message_to_other_processes(EnvironmentSettingsObject*, FlatPtr channel_name, ReadonlyBytes serialized_message, Core::Handle::NativeType shared_store_lifeline, ReadonlySpan<Core::Handle::NativeType> files);

// Defined on the Rust side.
void web_rust_broadcast_channel_deliver_message_locally(URL::FFI::FfiOrigin const* storage_key_origin, FlatPtr channel_name, URL::FFI::FfiOrigin const* source_origin, ReadonlyBytes serialized_message, Core::Handle::NativeType shared_store_lifeline, ReadonlySpan<Core::Handle::NativeType> files);
}

void web_html_broadcast_channel_post_message_to_other_processes(EnvironmentSettingsObject* settings_object, FlatPtr channel_name, ReadonlyBytes serialized_message, Core::Handle::NativeType shared_store_lifeline, ReadonlySpan<Core::Handle::NativeType> files)
{
    auto name = Utf16String::from_raw(channel_name);

    // NB: The UI process forwards the message to the other processes hosting an environment with its storage key, and
    //     each delivers it to its own BroadcastChannel objects.
    IPCSerializationRecord serialized;
    serialized.data.append(serialized_message.data(), serialized_message.size());
    PostedBroadcastChannelMessage posted_message {
        .environment_id = settings_object->id,
        .channel_name = Utf16FlyString::from_utf16(name.utf16_view()),
        .serialized_message = move(serialized),
        .shared_store_lifeline = SharedStoreLifeline { Core::Handle::adopt(shared_store_lifeline) },
        .files = {},
    };
    for (auto descriptor : files) {
        auto lent = Core::Handle::adopt(descriptor);
        auto duplicate = lent.duplicate();
        (void)lent.release();
        if (duplicate.is_error())
            return;
        posted_message.files.append(IPC::File::adopt_handle(duplicate.release_value()));
    }
    settings_object->page().client().page_did_post_broadcast_channel_message(posted_message);
}

void deliver_broadcast_channel_message_locally(BroadcastChannelMessage message)
{
    auto channel_name = Utf16String::from_utf16(message.channel_name.view());
    Vector<Core::Handle::NativeType> files;
    for (auto& file : message.files)
        files.append(file.take_handle().release());
    URL::RustIntegration::lend_origin_to_ffi(message.storage_key.origin, [&](URL::FFI::FfiOrigin const& storage_key_origin) {
        URL::RustIntegration::lend_origin_to_ffi(message.source_origin, [&](URL::FFI::FfiOrigin const& source_origin) {
            web_rust_broadcast_channel_deliver_message_locally(&storage_key_origin, move(channel_name).into_raw(), &source_origin, message.serialized_message.data.span(), message.shared_store_lifeline.handle.native(), files.span());
        });
    });
}

}
