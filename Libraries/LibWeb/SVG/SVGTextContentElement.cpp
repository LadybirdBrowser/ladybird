/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/SVG/SVGTextPositioningElement.h>

namespace Web::SVG {

SVGTextContentElement::SVGTextContentElement(DOM::RustMadePrefix prefix)
    : SVGGraphicsElement(prefix)
{
}

// NB: The SVG DOM text methods are implemented in Bindings/Rust/src/svg/svg_text_content_element.rs, which asks for
//     the glyph cells of the element's characters with the function below.
static_assert(sizeof(Layout::RustFFI::FfiSvgTextCharacterCell) == 24);
static_assert(offsetof(Layout::RustFFI::FfiSvgTextCharacterCell, alignment_point_y) == 16);
static_assert(offsetof(Layout::RustFFI::FfiSvgTextCharacterCell, starts_typographic_character) == 20);

extern "C" {
void web_svg_text_content_element_character_cells(SVGTextContentElement*, void* context, void (*callback)(void*, Layout::RustFFI::FfiSvgTextCharacterCell const*, size_t));
}

// Passes the glyph cell of every addressable character within the element, indexed as the SVG DOM text methods index
// them, to the callback.
// https://svgwg.org/svg2-draft/text.html#TermAddressableCharacter
// A character that is addressable by text positioning attributes and SVG DOM text methods.
// Characters discarded during layout such as collapsed white space characters are not addressable, neither are
// characters within an element with a value of none for the display property.
// Layout commits one cell per code unit of the character data in each rendered text content element's subtree, in
// document order, after processing its white space. An element that isn't rendered has no committed box, and so no
// cells at all.
void web_svg_text_content_element_character_cells(SVGTextContentElement* element, void* context, void (*callback)(void*, Layout::RustFFI::FfiSvgTextCharacterCell const*, size_t))
{
    auto& document = element->document();
    Layout::ForcedReadScope read { document };
    document.update_layout_if_needed_for_node(*element, DOM::UpdateLayoutReason::SVGTextContentElementTextQuery);
    auto const* layout_node = element->layout_node(read);
    if (!layout_node || !Painting::has_committed_box(*layout_node))
        return;
    auto cells = Painting::svg_text_character_cells(*layout_node);
    callback(context, cells.data(), cells.size());
}

void SVGTextContentElement::attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    Base::attribute_changed(name, old_value, value, namespace_);

    // The attributes adjust the advances of the element's characters, so the text has to be laid out with their new
    // values.
    if (old_value != value && name.is_one_of(AttributeNames::textLength, AttributeNames::lengthAdjust))
        set_needs_layout_update(DOM::SetNeedsLayoutReason::StyleChange);

    // The attributes position the characters of a text positioning element, so the text has to be laid out with their
    // new values.
    if (old_value != value && is<SVGTextPositioningElement>(*this) && name.is_one_of(AttributeNames::x, AttributeNames::y, AttributeNames::dx, AttributeNames::dy))
        set_needs_layout_update(DOM::SetNeedsLayoutReason::StyleChange);
}

}
