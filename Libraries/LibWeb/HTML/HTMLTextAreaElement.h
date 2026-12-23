/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2024, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <AK/Utf16View.h>
#include <LibCore/Timer.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Export.h>
#include <LibWeb/HTML/FormAssociatedTextControlElement.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::HTML {

class WEB_API HTMLTextAreaElement final : public FormAssociatedTextControlElement {
    WEB_WRAPPABLE(HTMLTextAreaElement, FormAssociatedTextControlElement);

public:
    virtual ~HTMLTextAreaElement() override;

    // ^EventTarget
    // https://html.spec.whatwg.org/multipage/interaction.html#the-tabindex-attribute:the-textarea-element
    // https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
    // https://html.spec.whatwg.org/multipage/semantics-other.html#concept-element-disabled
    virtual bool is_focusable() const override;

    virtual void did_lose_focus() override;
    virtual void did_receive_focus() override;

    virtual void inserted() override;

    virtual void children_changed(ChildrenChangedMetadata const&) override;

    // NB: libweb_rust keeps the raw value and the API value, see Rust/src/html/text_area.rs.
    Utf16String value() const { return api_value(); }

    // https://html.spec.whatwg.org/multipage/form-elements.html#the-textarea-element:concept-fe-api-value-3
    Utf16String api_value() const;

    // NB: libweb_rust runs these for the element, see Rust/src/dom/hooks.rs.
    void run_text_area_step(DOM::RustFFI::TextAreaStep);

    WebIDL::UnsignedLong cols() const;
    WebIDL::UnsignedLong rows() const;

    // https://html.spec.whatwg.org/multipage/form-elements.html#the-textarea-element:concept-fe-mutable
    virtual bool is_mutable() const override;

    bool shows_placeholder() const;

private:
    explicit HTMLTextAreaElement(DOM::RustMadePrefix);

    virtual void visit_edges(Cell::Visitor&) override;

    // NB: This is the first member, where libweb_rust finds it, see Rust/src/html/text_control.rs.
    DOM::RustFFI::TextControlCore m_text_control_core {
        .value = {},
        .flags = 0,
        .selection_direction = DOM::RustFFI::SELECTION_DIRECTION_NONE,
        .selection_end_affinity = DOM::RustFFI::TEXT_AFFINITY_DOWNSTREAM,
        .selection_start = 0,
        .selection_end = 0,
        .line_move_inline_coordinate = 0,
        .text_node = {},
    };

    // NB: libweb_rust finds this right after the core, see Rust/src/html/text_area.rs.
    DOM::RustFFI::TextAreaCore m_text_area_core {};
};

}
