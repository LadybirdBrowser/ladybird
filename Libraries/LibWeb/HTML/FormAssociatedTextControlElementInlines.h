/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

// NB: The shell FormAssociatedTextControlElement.h, which Rust/build.rs generates, ends by including this.

#include <AK/Utf16String.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::HTML {

// NB: libweb_rust keeps the value, the selection and the flags of a text control in its core, and runs the APIs of the
//     selection, see Rust/src/html/text_control.rs.
WEB_API DOM::RustFFI::TextControlCore& text_control_core(FormAssociatedTextControlElement const&);

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-textarea/input-relevant-value
WEB_API Utf16String text_control_relevant_value(FormAssociatedTextControlElement const&);

// The text node in the shadow tree of the element that shows its value.
GC::Ptr<DOM::Text> text_control_text_node(FormAssociatedTextControlElement const&);

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#selection-direction
enum class SelectionDirection : u8 {
    Forward = DOM::RustFFI::SELECTION_DIRECTION_FORWARD,
    Backward = DOM::RustFFI::SELECTION_DIRECTION_BACKWARD,
    None = DOM::RustFFI::SELECTION_DIRECTION_NONE,
};

struct TextControlSelection {
    WebIDL::UnsignedLong start { 0 };
    WebIDL::UnsignedLong end { 0 };
    SelectionDirection direction { SelectionDirection::None };

    bool operator==(TextControlSelection const&) const = default;
};
WEB_API TextControlSelection text_control_selection(FormAssociatedTextControlElement const&);

// Whether the selectionStart and selectionEnd IDL attributes apply to the element.
WEB_API bool text_control_selection_applies(FormAssociatedTextControlElement const&);

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#set-the-selection-range
WEB_API void text_control_set_the_selection_range(FormAssociatedTextControlElement&, Optional<WebIDL::UnsignedLong> start, Optional<WebIDL::UnsignedLong> end, SelectionDirection = SelectionDirection::None, DOM::RustFFI::SelectionSource = DOM::RustFFI::SelectionSource::Dom);

GC::Ptr<DOM::Position> text_control_cursor_position(FormAssociatedTextControlElement const&);

WEB_API bool can_select_accessible_text(FormAssociatedTextControlElement const&, Page const&);
WEB_API bool can_edit_accessible_text(FormAssociatedTextControlElement const&, Page const&);

// NB: libweb_rust calls this, see Rust/src/dom/hooks.rs.
bool run_text_control_step(FormAssociatedTextControlElement&, DOM::RustFFI::TextControlStep);

}
