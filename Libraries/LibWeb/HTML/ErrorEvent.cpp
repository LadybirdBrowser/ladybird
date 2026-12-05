/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/Realm.h>
#include <LibWeb/Bindings/RustEventTarget.h>
#include <LibWeb/HTML/ErrorEvent.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/error_event.rs.
DOM::Event* web_rust_error_event_create(JSVM*, void* realm, FlatPtr type, FlatPtr message);
}

GC::Ref<DOM::Event> create_error_event(JS::Realm& realm, Utf16FlyString const& type, Utf16String const& message)
{
    return *web_rust_error_event_create(JS::HostABI::vm_to_abi(realm.vm()), &realm, type.raw_identity(), message.raw_identity());
}

}
