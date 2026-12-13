/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/NodeList.h>
#include <LibWeb/DOM/RustFFI.h>

namespace Web::DOM {

NodeList::NodeList(Storage storage)
{
    if (storage == Storage::Static)
        set_embedder_flags(embedder_flags() | RustFFI::WRAPPABLE_IS_STATIC_NODE_LIST);
}

NodeList::~NodeList() = default;

// The steps of the members of NodeList, as web_dom_node_list_steps() takes them.
enum class NodeListSteps : u8 {
    Length,
    Item,
};

extern "C" {

// NB: The Rust bindings run the members of NodeList, see Bindings/Rust/src/dom/node_list.rs, and call this for the
//     length and the indexth node of the list, which the classes that implement NodeList find.
WEB_API FlatPtr web_dom_node_list_steps(NodeList const*, NodeListSteps, u32 index);

FlatPtr web_dom_node_list_steps(NodeList const* list, NodeListSteps steps, u32 index)
{
    switch (steps) {
    case NodeListSteps::Length:
        return list->length();
    case NodeListSteps::Item:
        return bit_cast<FlatPtr>(list->item(index));
    }
    VERIFY_NOT_REACHED();
}
}

}
