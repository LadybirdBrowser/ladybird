/*
 * Copyright (c) 2020, Matthew Olsson <mattco@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Weak.h>
#include <LibWeb/CSS/PresentationalHint.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/Export.h>
#include <LibWeb/HTML/GlobalEventHandlers.h>
#include <LibWeb/HTML/HTMLOrSVGOrMathMLElement.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/SVG/AttributeNames.h>
#include <LibWeb/SVG/SVGLength.h>

namespace Web::SVG {

class WEB_API AK_COMPACT_EMPTY_BASES SVGElement
    : public DOM::Element
    , public HTML::GlobalEventHandlers
    , public HTML::HTMLOrSVGOrMathMLElement<SVGElement> {
    WEB_WRAPPABLE(SVGElement, DOM::Element);

public:
    // ^EventTarget
    virtual bool is_focusable() const override;

    bool is_in_never_rendered_subtree() const;

    GC::Ptr<SVGElement const> corresponding_element() const;
    void set_corresponding_element(Badge<SVGUseElement>, SVGElement&);
    GC::Ptr<SVGSVGElement> owner_svg_element();
    GC::Ptr<SVGSVGElement> outermost_svg_element();
    GC::Ptr<SVGElement> viewport_element();

    bool should_include_in_accessibility_tree() const;
    virtual Optional<ARIA::Role> default_role() const override;

    Gfx::Size<double> viewport_size_for_percentage_resolution(Layout::BegunRead const& read);

    // Republishes the element's parsed attributes to the layout node arena, which is where a running
    // layout pass reads them.
    void publish_svg_attribute_facts();

    bool is_resource_element() const;
    bool is_referenceable_in_display_none_subtree() const;

    virtual bool is_presentational_hint(Utf16FlyString const&) const final override;
    virtual void apply_presentational_hints(Vector<CSS::StyleProperty>&) const final override;
    virtual bool publishes_presentational_hints_on_arrival() const final override { return true; }
    virtual Vector<CSS::PresentationalHint>* own_published_presentational_hint_properties() const final override { return &m_published_presentational_hint_properties; }
    Vector<CSS::StyleProperty> const& presentation_attribute_style() const;
    void publish_presentation_attribute_style();

    virtual SVGFitToViewBox const* fit_to_view_box() const { return nullptr; }

    void register_resource_box_referencing_element(Badge<DOM::CommitMessages>, DOM::Element&);
    void mark_resource_box_referencing_elements_for_content_change();
    void update_boxes_clipped_by_enclosing_clip_path_after_style_change(Layout::BegunRead const&, CSS::InstalledStyle const& old_style, CSS::InstalledStyle const& new_style);
    void note_svg_paint_resource_description_may_have_changed();

    RefPtr<CSS::StyleValue const> parse_presentation_attribute(CSS::PropertyID, Utf16View) const;

protected:
    explicit SVGElement(DOM::RustMadePrefix);
    virtual void visit_edges(Cell::Visitor&) override;

    virtual void attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;
    virtual void adopted_from(DOM::Document&) override;
    virtual WebIDL::ExceptionOr<void> cloned(DOM::Node&, bool) const override;
    virtual void children_changed(ChildrenChangedMetadata const&) override;
    virtual void inserted() override;
    virtual void removed_from(IsSubtreeRoot, Node* old_ancestor, Node& old_root) override;
    virtual void moved_from(IsSubtreeRoot, GC::Ptr<Node> old_ancestor) override;
    void update_use_elements_that_reference_this();
    bool describes_svg_paint_resource() const;
    void remove_from_use_element_that_reference_this();
    void mark_resource_box_referencing_elements_for_layout_tree_update();
    void mark_resource_box_referencing_elements_for_layout_update();

private:
    struct RareData;
    virtual OwnPtr<DOM::Node::RareData> create_rare_data() const override;

    void update_presentation_attribute_style(Utf16FlyString const& name, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_);

    enum class ElementInstancesToInvalidate {
        All,
        InDocument,
    };
    void invalidate_element_instances(ElementInstancesToInvalidate);

    mutable Optional<Vector<CSS::StyleProperty>> m_presentation_attribute_style;
    mutable Vector<CSS::PresentationalHint> m_published_presentational_hint_properties;

    // Elements whose layout subtrees contain a <mask>, <clipPath>, or <pattern> resource box built
    // from this element. Their subtrees must be rebuilt when this element is removed, since resource
    // boxes are not attached under this element's own layout position.
    Vector<GC::Weak<DOM::Element>> m_resource_box_referencing_elements;
};

}
