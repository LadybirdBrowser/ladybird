/*
 * Copyright (c) 2021-2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/Utf16FlyString.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/NodeList.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Forward.h>

namespace Web::DOM {

// https://dom.spec.whatwg.org/#interface-nodelist
class NodeList : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(NodeList, node_list)

public:
    [[nodiscard]] static GC::Ref<NodeList> create_live(Node& root, RustFFI::CollectionScope, RustFFI::CollectionFilter, Optional<Utf16FlyString> const& name = {});
    [[nodiscard]] static GC::Ref<NodeList> create_static(ReadonlySpan<GC::Ref<Node>>);

    WEB_API u32 length() const;
    WEB_API Node const* item(u32 index) const;
};

}
