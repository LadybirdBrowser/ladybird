/*
 * Copyright (c) 2022, Daniel Ehrenberg <dan@littledan.dev>
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2023-2024, Kenneth Myhra <kennethmyhra@serenityos.org>
 * Copyright (c) 2023, Idan Horowitz <idan.horowitz@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/StructuredSerialize.h>

namespace Web::HTML {

// The algorithms of structured serialization, which Libraries/LibWeb/Bindings/Rust/src/html/structured_serialize runs.
extern "C" {
void web_rust_serializable_storage_registry(void* context, void (*append)(void*, u16 interface_name, ReadonlyBytes identifier));
}

Vector<SerializableRegistryEntry> serializable_storage_registry()
{
    Vector<SerializableRegistryEntry> entries;
    web_rust_serializable_storage_registry(&entries, [](void* context, u16 interface_name, ReadonlyBytes identifier) {
        static_cast<Vector<SerializableRegistryEntry>*>(context)->append({ static_cast<Bindings::InterfaceName>(interface_name), StringView { identifier } });
    });
    return entries;
}

}
