/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibUnicode/CharacterTypes.h>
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

// https://html.spec.whatwg.org/multipage/dom.html#text-node-directionality
Optional<Element::Directionality> Text::directionality() const
{
    // 1. If text's data does not contain a code point whose bidirectional character type is L, AL, or R, then return null.
    // 2. Let codePoint be the first code point in text's data whose bidirectional character type is L, AL, or R.
    Optional<Unicode::BidiClass> found_character_bidi_class;
    for (auto code_point : data()) {
        auto bidi_class = Unicode::bidirectional_class(code_point);
        if (first_is_one_of(bidi_class, Unicode::BidiClass::LeftToRight, Unicode::BidiClass::RightToLeftArabic, Unicode::BidiClass::RightToLeft)) {
            found_character_bidi_class = bidi_class;
            break;
        }
    }
    if (!found_character_bidi_class.has_value())
        return {};

    // 3. If codePoint is of bidirectional character type AL or R, then return 'rtl'.
    if (first_is_one_of(*found_character_bidi_class, Unicode::BidiClass::RightToLeftArabic, Unicode::BidiClass::RightToLeft))
        return Element::Directionality::Rtl;

    // 4. If codePoint is of bidirectional character type L, then return 'ltr'.
    // NOTE: codePoint should always be of bidirectional character type L by this point, so we can just return 'ltr' here.
    VERIFY(*found_character_bidi_class == Unicode::BidiClass::LeftToRight);
    return Element::Directionality::Ltr;
}

}
