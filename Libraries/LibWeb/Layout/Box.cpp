/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2022, Sam Atkins <atkinssj@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/Layout/Box.h>
#include <LibWeb/Layout/TreeBuilder.h>

namespace Web::Layout {

Box::Box(DOM::Document& document, BindToPreparedArenaSlot bind, Compositing::RustFFI::NodeSlotId slot, RustFFI::NodeKind kind)
    : NodeWithStyle(document, bind, slot, kind)
{
}

Optional<HTML::ShownImage> Box::shown_image() const
{
    VERIFY(kind() == RustFFI::NodeKind::ImageBox);
    if (auto const* owned = RustFFI::document_host_owned_image_provider(document_host(), Node::slot_id(this)))
        return generated_content_shown_image(owned);
    auto const* element = as_if<DOM::Element>(dom_node());
    return element ? HTML::shown_image_of(*element) : Optional<HTML::ShownImage> {};
}

}
