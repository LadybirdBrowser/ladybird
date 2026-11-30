/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2023, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/HTML/HTMLElement.h>

namespace Web::HTML {

class HTMLMeterElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLMeterElement, HTMLElement);

public:
    virtual ~HTMLMeterElement() override;

    double value() const;
    void set_value(double);
    double min() const;
    void set_min(double value);
    double max() const;
    void set_max(double value);
    double low() const;
    void set_low(double value);
    double high() const;
    void set_high(double value);
    double optimum() const;
    void set_optimum(double value);

    // ^HTMLElement
    virtual void inserted() override;

    enum class ValueState : u8 {
        Optimal,
        Suboptimal,
        EvenLessGood,
    };
    ValueState value_state() const { return m_cached_value_state; }

private:
    explicit HTMLMeterElement(DOM::RustMadePrefix);
    virtual void visit_edges(Cell::Visitor&) override;

    // ^DOM::Element
    virtual void attribute_changed(Utf16FlyString const& local_name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;

    virtual void computed_properties_changed() override;

    void create_shadow_tree_if_needed();

    void update_meter_value_element();

    GC::Ptr<DOM::Element> m_meter_bar_element;
    GC::Ptr<DOM::Element> m_meter_value_element;
    ValueState m_cached_value_state { ValueState::Optimal };
};

}
