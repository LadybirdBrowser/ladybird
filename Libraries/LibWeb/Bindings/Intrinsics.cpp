/*
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/Bindings/Intrinsics.h>

namespace Web::Bindings {

// NB: The Rust bindings keep the objects of each realm, see Libraries/LibWeb/Bindings/Rust/src/bindings/intrinsics.rs.
extern "C" {
JSObject* web_bindings_intrinsic(void* realm, IntrinsicKind, FlatPtr name);
void web_bindings_set_intrinsic(void* realm, IntrinsicKind, FlatPtr name, JSObject*);
}

JS::Object* find_intrinsic(JS::Realm& realm, IntrinsicKind kind, Utf16FlyString const& name)
{
    return JS::HostABI::object_from_abi(web_bindings_intrinsic(&realm, kind, name.raw_identity()));
}

void remember_intrinsic(JS::Realm& realm, IntrinsicKind kind, Utf16FlyString const& name, JS::Object& object)
{
    web_bindings_set_intrinsic(&realm, kind, name.raw_identity(), JS::HostABI::object_to_abi(&object));
}

}
