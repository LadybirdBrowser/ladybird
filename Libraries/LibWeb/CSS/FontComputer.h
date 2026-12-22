/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <LibGC/Cell.h>
#include <LibWeb/Forward.h>

namespace Web::CSS {

// The font computer of a document, https://drafts.csswg.org/css-font-loading/#font-source, which is the FontComputer of
// Bindings/Rust/src/css/font_computer.rs.
extern "C" {
GC::ForeignCell* web_css_font_computer_create(DOM::Document&, HTML::EnvironmentSettingsObject&);
u64 web_css_font_computer_publish(GC::ForeignCell const&, u64 published_generation);
u64 web_css_font_computer_environment_generation(GC::ForeignCell const&);
void web_css_font_computer_take_in_resolutions_against_older_tables(GC::ForeignCell const&);
void web_css_font_computer_did_end_flown_style_drain(GC::ForeignCell const&);
bool web_css_font_computer_should_defer_initial_paint(GC::ForeignCell const&);
bool web_css_font_computer_has_completed_initial_paint(GC::ForeignCell const&, bool& had_pending_fonts);
size_t web_css_font_computer_font_face_count(GC::ForeignCell const&);
void web_css_font_computer_set_fonts_are_pending_on_the_environment(GC::ForeignCell const&, bool);

// Requests the loads that render passes wanted, and answers whether any face was requested; see
// Bindings/Rust/src/css/font_face.rs.
bool web_css_request_wanted_pending_faces();
}

}
