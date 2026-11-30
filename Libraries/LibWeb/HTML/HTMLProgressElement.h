/*
 * Copyright (c) 2020-2022, the SerenityOS developers.
 * Copyright (c) 2023, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/HTML/HTMLElement.h>

namespace Web::HTML {

class HTMLProgressElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLProgressElement, HTMLElement);

public:
    virtual ~HTMLProgressElement() override;

    double value() const;
    void set_value(double);

    WebIDL::Double max() const;
    void set_max(WebIDL::Double value);

    double position() const;

    // ^HTMLElement
    virtual void inserted() override;

private:
    explicit HTMLProgressElement(DOM::RustMadePrefix);

    // ^DOM::Node
    virtual void visit_edges(Cell::Visitor&) override;

    // ^DOM::Element
    virtual void attribute_changed(Utf16FlyString const& local_name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;

    virtual void computed_properties_changed() override;

    void create_shadow_tree_if_needed();

    void update_progress_value_element();

    bool is_determinate() const { return has_attribute(HTML::AttributeNames::value); }

    GC::Ptr<DOM::Element> m_progress_bar_element;
    GC::Ptr<DOM::Element> m_progress_value_element;
};

}
