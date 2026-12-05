/*
 * Copyright (c) 2021-2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2021-2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteBuffer.h>
#include <LibWeb/WebIDL/AbstractOperations.h>
#include <LibWeb/WebIDL/CallbackType.h>

namespace Web::WebIDL {

// NB: The Rust bindings get the copy, in Libraries/LibWeb/Bindings/Rust/src/webidl/buffers.rs.
extern "C" bool web_webidl_get_buffer_source_copy(void* buffer_source, ByteBuffer* bytes, u8* (*allocate)(ByteBuffer*, size_t));

// https://webidl.spec.whatwg.org/#dfn-get-buffer-source-copy
ErrorOr<ByteBuffer> get_buffer_source_copy(void* buffer_source)
{
    ByteBuffer bytes;
    auto copied = web_webidl_get_buffer_source_copy(buffer_source, &bytes, [](ByteBuffer* bytes, size_t length) -> u8* {
        auto buffer = ByteBuffer::create_uninitialized(length);
        if (buffer.is_error())
            return nullptr;
        *bytes = buffer.release_value();
        return bytes->data();
    });
    if (!copied)
        return Error::from_errno(ENOMEM);
    return bytes;
}

extern "C" {
// Defined in Bindings/Rust/src/webidl/callback_type.rs.
CallbackType* web_webidl_create_native_callback(HTML::EnvironmentSettingsObject&, NativeCallbackSteps&);

// Called by Bindings/Rust/src/webidl/callback_type.rs.
void web_webidl_run_native_callback_steps(NativeCallbackSteps&, DOM::Event*);
}

GC::Ref<CallbackType> create_native_callback(HTML::EnvironmentSettingsObject& settings_object, GC::Ref<NativeCallbackSteps> steps)
{
    return *web_webidl_create_native_callback(settings_object, *steps);
}

void web_webidl_run_native_callback_steps(NativeCallbackSteps& steps, DOM::Event* event)
{
    steps.function()(event);
}

}
