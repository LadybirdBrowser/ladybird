/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibUnicode/CharacterTypes.h>
#include <LibUnicode/Segmenter.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Editing/SpellingMarkers.h>
#include <LibWeb/Layout/TextNode.h>

namespace Web::DOM {

#if ARCH(X86_64) && !defined(AK_OS_WINDOWS)
static_assert(sizeof(Text) == 104);
#endif

struct Text::RareData final
    : CharacterData::RareData
    , SlottableMixin::RareData {
    AK_ALLOC_WITH_KMALLOC;

    virtual void visit_edges(Cell::Visitor& visitor) override
    {
        CharacterData::RareData::visit_edges(visitor);
        SlottableMixin::RareData::visit_edges(visitor);
    }

    // The state of the Text node beyond that of every CharacterData node, whose layout libweb_rust defines (see
    // Rust/src/dom/node_core.rs), which reads it in place, and traces its assigned slot.
    // OPTIMIZATION: Only a Text node assigned to a slot, or the text node of a text control, has any of this state, so
    //               it lives here, and every Text node is a smaller cell.
    RustFFI::TextCore text_core { .assigned_slot = {}, .max_length = RustFFI::TEXT_NO_MAX_LENGTH };
};

OwnPtr<Node::RareData> Text::create_rare_data() const
{
    // NB: libweb_rust reads the core where the rare data keeps it.
    static_assert(offsetof(RareData, text_core) == RustFFI::TEXT_RARE_DATA_CORE_OFFSET);
    return make<RareData>();
}

RustFFI::TextCore const* Text::text_core() const
{
    auto const* text_rare_data = static_cast<RareData const*>(rare_data());
    return text_rare_data ? &text_rare_data->text_core : nullptr;
}

RustFFI::TextCore& Text::ensure_text_core()
{
    return static_cast<RareData&>(ensure_rare_data()).text_core;
}

Optional<size_t> Text::max_length() const
{
    auto const* core = text_core();
    if (!core || core->max_length == RustFFI::TEXT_NO_MAX_LENGTH)
        return {};
    return core->max_length;
}

void Text::set_max_length(Optional<size_t> max_length)
{
    VERIFY(!max_length.has_value() || *max_length < RustFFI::TEXT_NO_MAX_LENGTH);
    if (!max_length.has_value()) {
        // NB: A Text node without rare data has no maximum length.
        if (text_core())
            ensure_text_core().max_length = RustFFI::TEXT_NO_MAX_LENGTH;
        return;
    }
    ensure_text_core().max_length = static_cast<u32>(*max_length);
}

Element* Text::assigned_slot_in_core() const
{
    auto const* core = text_core();
    return core ? core->assigned_slot.ptr() : nullptr;
}

void Text::set_assigned_slot_in_core(Badge<SlottableMixin>, Element* slot)
{
    // NB: A Text node without rare data has no assigned slot.
    if (!slot && !text_core())
        return;
    ensure_text_core().assigned_slot = slot;
}

SlottableMixin::RareData* Text::slottable_rare_data()
{
    return static_cast<RareData*>(rare_data());
}

SlottableMixin::RareData& Text::ensure_slottable_rare_data()
{
    return static_cast<RareData&>(ensure_rare_data());
}

static_assert(is_shell_of_rust_object<Text, RustFFI::TextObject>);

Text::Text(VtableProbe probe)
    : CharacterData(probe)
{
    // NB: libweb_rust reads a Text node as the TextPrefix it starts with, which holds no fields beyond those of
    //     CharacterData, and the rest of its state in its rare data.
    static_assert(sizeof(Text) == sizeof(RustFFI::TextPrefix));
    static_assert(sizeof(Text) == sizeof(CharacterData));
}

GC::Ref<Text> Text::create(Document& document, Utf16String data)
{
    return static_cast<Text&>(*RustFFI::rust_dom_create_text(&document, move(data).into_raw()));
}

// Spelling markers belong to the document whose spellchecker flagged the text, so they stay behind when the text moves
// to another document.
void Text::adopted_from(Document& old_document)
{
    Base::adopted_from(old_document);
    if (has_spelling_markers())
        old_document.spelling_markers().remove_all(*this);
}

// https://dom.spec.whatwg.org/#dom-text-splittext
// https://dom.spec.whatwg.org/#concept-text-split
WebIDL::ExceptionOr<GC::Ref<Text>> Text::split_text(size_t offset)
{
    // 1. Let length be node’s length.
    auto length = this->length();

    // 2. If offset is greater than length, then throw an "IndexSizeError" DOMException.
    if (offset > length)
        return WebIDL::IndexSizeError::create("Split offset is greater than length"_utf16);

    // 3. Let count be length minus offset.
    // 4. Let new data be the result of substringing data with node node, offset offset, and count count.
    // 5. Let new node be a new Text node, with the same node document as node. Set new node’s data to new data.
    // 6. Let parent be node’s parent.
    // 7. If parent is not null, then:
    // 8. Replace data with node node, offset offset, count count, and data the empty string.
    // 9. Return new node.
    // NB: libweb_rust runs these steps, see Rust/src/dom/character_data.rs.
    GC::Ptr<Text> new_node = static_cast<Text*>(RustFFI::rust_dom_split_text(this, offset));
    if (!new_node)
        return WebIDL::IndexSizeError::create("Replacement offset out of range."_utf16);
    return GC::Ref { *new_node };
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
