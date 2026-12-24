/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Layout/Node.h>

namespace Web::DOM {

#if ARCH(X86_64) && !defined(AK_OS_WINDOWS)
static_assert(sizeof(Text) == 104);
#endif

static_assert(is_shell_of_rust_object<Text, RustFFI::TextObject>);

Text::Text(VtableProbe probe)
    : CharacterData(probe)
{
    // NB: libweb_rust reads a Text node as the TextPrefix it starts with, which holds no fields beyond those of
    //     CharacterData, and the rest of its state in its extras.
    static_assert(sizeof(Text) == sizeof(RustFFI::TextPrefix));
    static_assert(sizeof(Text) == sizeof(CharacterData));
}

GC::Ref<Text> Text::create(Document& document, Utf16String data)
{
    return static_cast<Text&>(*RustFFI::rust_dom_create_text(&document, move(data).into_raw()));
}

void Text::set_style_node_id(CSS::StyleNodeID style_node_id)
{
    if (m_core.style_node_id == style_node_id)
        return;
    auto old_style_node_id = m_core.style_node_id;
    m_core.style_node_id = style_node_id;
    Layout::Node::dom_node_style_node_changed(*this, old_style_node_id);
}

}
