/*
 * Copyright (c) 2021, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Alexander Narsudinov <a.narsudinov@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/NamedNodeMap.h>

namespace Web::DOM {

// Defined in Bindings/Rust/src/dom/named_node_map.rs.
extern "C" void* web_named_node_map_create(Element*);

GC::Ref<NamedNodeMap> NamedNodeMap::create(Element& element)
{
    return GC::Ref { *static_cast<NamedNodeMap*>(web_named_node_map_create(&element)) };
}

}
