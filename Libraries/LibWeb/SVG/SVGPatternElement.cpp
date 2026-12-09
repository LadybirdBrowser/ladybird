/*
 * Copyright (c) 2026, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/SVG/AttributeNames.h>
#include <LibWeb/SVG/FragmentIdentifier.h>
#include <LibWeb/SVG/SVGPatternElement.h>

namespace Web::SVG {

SVGPatternElement::SVGPatternElement(DOM::RustMadePrefix prefix)
    : SVGElement(prefix)
{
}

void SVGPatternElement::initialize_element()
{
    SVGFitToViewBox::initialize_fit_to_view_box(*this);
}

void SVGPatternElement::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    SVGFitToViewBox::visit_edges(visitor);
}

void SVGPatternElement::attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    Base::attribute_changed(name, old_value, value, namespace_);
    SVGFitToViewBox::attribute_changed(*this, name, value);

    // A pattern that names this one inherits the attributes it does not carry, so a change here is a change to every
    // pattern whose chain passes through this one.
    if (auto id = this->id(); id.has_value() && m_list_node.is_in_list())
        document().republish_svg_patterns_inheriting_from(*id);
}

void SVGPatternElement::inserted()
{
    Base::inserted();
    update_document_pattern_list_membership();
}

void SVGPatternElement::removed_from(IsSubtreeRoot is_subtree_root, Node* old_ancestor, Node& old_root)
{
    Base::removed_from(is_subtree_root, old_ancestor, old_root);
    update_document_pattern_list_membership();
}

void SVGPatternElement::moved_from(IsSubtreeRoot is_subtree_root, GC::Ptr<Node> old_ancestor)
{
    Base::moved_from(is_subtree_root, old_ancestor);
    update_document_pattern_list_membership();
}

void SVGPatternElement::finalize()
{
    Base::finalize();

    // A collected pattern may never run its removal steps, so unlink it here rather than leave the document's list
    // holding a destroyed node. Nothing is republished: this runs during a collection, which may already have finalized
    // the other patterns and the document.
    if (m_list_node.is_in_list())
        m_list_node.remove();
}

// Every connected pattern takes part, shadow trees included: a pattern's `href` resolves in the document scope, so a
// pattern inside a <use> shadow tree can still inherit from a template in the document.
void SVGPatternElement::update_document_pattern_list_membership()
{
    if (is_connected() == m_list_node.is_in_list())
        return;
    if (is_connected())
        document().register_svg_pattern_element({}, *this);
    else
        document().unregister_svg_pattern_element({}, *this);
}

Optional<Utf16String> SVGPatternElement::href_attribute_value() const
{
    if (has_attribute(AttributeNames::href))
        return get_attribute(AttributeNames::href);
    return get_attribute(AttributeNames::xlink_href);
}

Optional<Utf16String> SVGPatternElement::linked_id() const
{
    // FIXME: This can only resolve same-document references. The spec allows cross-document references.
    auto link = href_attribute_value();
    if (!link.has_value() || link->is_empty())
        return {};

    auto url = document().encoding_parse_url(*link);
    if (!url.has_value())
        return {};

    auto id = url->fragment();
    if (!id.has_value() || id->is_empty())
        return {};

    return decode_fragment_identifier(id.value());
}

}
