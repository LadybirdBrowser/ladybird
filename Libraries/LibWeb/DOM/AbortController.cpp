/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/AbortController.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/StructuredSerializeTypes.h>

namespace Web::DOM {

extern "C" {
void* web_rust_abort_controller_create();
AbortSignal* web_rust_abort_controller_signal(AbortController const*);
void web_rust_abort_controller_abort_with_serialized_reason(HTML::EnvironmentSettingsObject&, AbortController*, HTML::IPCSerializationRecord const* abort_reason);
}

GC::Ref<AbortController> AbortController::create()
{
    return *static_cast<AbortController*>(web_rust_abort_controller_create());
}

GC::Ref<AbortSignal> AbortController::signal() const
{
    return *web_rust_abort_controller_signal(this);
}

void AbortController::abort_with_serialized_reason(HTML::EnvironmentSettingsObject& settings, Optional<ByteBuffer> const& serialized_abort_reason)
{
    Optional<HTML::IPCSerializationRecord> record;
    if (serialized_abort_reason.has_value()) {
        record = HTML::IPCSerializationRecord {};
        record->data.append(serialized_abort_reason->data(), serialized_abort_reason->size());
    }
    web_rust_abort_controller_abort_with_serialized_reason(settings, this, record.has_value() ? &*record : nullptr);
}

}
