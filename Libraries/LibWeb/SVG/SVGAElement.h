/*
 * Copyright (c) 2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/SVG/SVGGraphicsElement.h>
#include <LibWeb/SVG/SVGURIReference.h>

namespace Web::SVG {

class SVGAElement final
    : public SVGGraphicsElement
    , public SVGURIReferenceMixin<SupportsXLinkHref::Yes> {
    WEB_WRAPPABLE(SVGAElement, SVGGraphicsElement);

public:
    virtual ~SVGAElement() override;

    GC::Ref<SVGAnimatedString> target();

    GC::Ref<DOM::DOMTokenList> rel_list();

    virtual CSS::ElementBoxKind box_kind() const override;

private:
    explicit SVGAElement(DOM::RustMadePrefix);
    virtual void visit_edges(Cell::Visitor&) override;

    // ^DOM::Element
    virtual void attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;
    virtual i32 default_tab_index_value() const override;
    virtual bool is_focusable() const override;

    // NB: libweb_rust runs the activation behavior, see Rust/src/html/hyperlink.rs.
    virtual bool has_activation_behavior() const override { return true; }

    GC::Ptr<DOM::DOMTokenList> m_rel_list;

    GC::Ptr<SVGAnimatedString> m_target;
};

}
