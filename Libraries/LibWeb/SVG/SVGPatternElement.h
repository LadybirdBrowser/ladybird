/*
 * Copyright (c) 2026, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/IntrusiveList.h>
#include <LibWeb/Forward.h>
#include <LibWeb/SVG/SVGElement.h>
#include <LibWeb/SVG/SVGFitToViewBox.h>

namespace Web::SVG {

class SVGPatternElement
    : public SVGElement
    , public SVGFitToViewBox {
    WEB_WRAPPABLE(SVGPatternElement, SVGElement);

public:
    virtual ~SVGPatternElement() override = default;

    virtual SVGFitToViewBox const* fit_to_view_box() const override { return this; }

    virtual void attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;
    virtual void inserted() override;
    virtual void removed_from(IsSubtreeRoot, Node* old_ancestor, Node& old_root) override;
    virtual void moved_from(IsSubtreeRoot, GC::Ptr<Node> old_ancestor) override;
    virtual void finalize() override;

    Optional<Utf16String> href_attribute_value() const;
    // The id this pattern's href names, if any.
    Optional<Utf16String> linked_id() const;

protected:
    explicit SVGPatternElement(DOM::RustMadePrefix);

    virtual void initialize_element() override;
    virtual void visit_edges(Cell::Visitor&) override;

private:
    void update_document_pattern_list_membership();

    IntrusiveListNode<SVGPatternElement> m_list_node;

public:
    using DocumentPatternElementList = IntrusiveList<&SVGPatternElement::m_list_node>;
};

}
