/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

// NB: The shell HTMLElement.h, which Rust/build.rs generates, ends by including this.

#include <AK/Utf16String.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

// NB: libweb_rust keeps the state of HTML elements and runs their steps, see Rust/src/html/html_element.rs.

WEB_API bool is_mutable(HTMLElement const&);
bool uses_button_layout(HTMLElement const&);
WEB_API Utf16String get_the_text_steps(HTMLElement&);
GC::Ptr<DOM::Element> scroll_parent(HTMLElement const&);

// NB: libweb_rust calls these, see Rust/src/dom/hooks.rs.
bool show_validation_message(HTMLElement&);
void read_rendered_text_box(void const* read, DOM::Node*, DOM::RustFFI::RenderedTextBox*);
bool run_offset_parent_step(void const* read, DOM::Node*, DOM::RustFFI::OffsetParentStep);
void keyboard_scroll_editability_changed(DOM::Node* document);

WEB_API GC::Ref<DOM::DocumentFragment> template_contents(HTMLTemplateElement const&);

}
