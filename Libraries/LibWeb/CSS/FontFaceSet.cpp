/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/FontComputer.h>
#include <LibWeb/CSS/FontFaceSet.h>
#include <LibWeb/CSS/FontFaceState.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Page/RenderingStats.h>

// The FontFaceSet implementation is in Libraries/LibWeb/Bindings/Rust/src/css/font_face_set.rs. This is what C++ asks
// of it, and what it asks of the document that LibWeb keeps in C++.

namespace Web::CSS {

extern "C" {

// Defined in Bindings/Rust/src/css/exports.rs.
void* web_font_face_set_create(void* environment);
size_t web_font_face_set_size(void* set);
void* web_font_face_set_relevant_settings_object(void* set);
void web_font_face_set_add_css_connected_font(void* set, void* font_face);
void web_font_face_set_remove_css_connected_font(void* set, void* font_face);
void web_font_face_set_synchronize_css_connected_font_order(void* set);
void web_font_face_set_set_is_pending_on_the_environment(void* set, bool is_pending_on_the_environment);

// Declared in Bindings/Rust/src/css/font_face_set.rs.
void web_css_font_face_set_record_loading_fonts(void* set, size_t count);
void web_css_font_face_set_update_layout(void* set, bool skip_if_running);
bool web_css_font_face_set_for_each_font_face_rule(void* set, void* context, void (*callback)(void*, u64, size_t));
void web_css_font_face_set_synchronize_font_computer(void* set, void* const* font_faces, size_t count);
}

static FontFaceState& state_from_abi(void* font_face)
{
    return *static_cast<FontFaceState*>(font_face);
}

static FontFaceSet& set_from_abi(void* set)
{
    return *static_cast<FontFaceSet*>(set);
}

GC::Ref<FontFaceSet> FontFaceSet::create(HTML::EnvironmentSettingsObject& environment)
{
    return *static_cast<FontFaceSet*>(web_font_face_set_create(static_cast<GC::Cell*>(&environment)));
}

size_t FontFaceSet::set_size()
{
    return web_font_face_set_size(this);
}

void FontFaceSet::add_css_connected_font(NonnullRefPtr<FontFaceState> font_face)
{
    web_font_face_set_add_css_connected_font(this, font_face.ptr());
}

void FontFaceSet::remove_css_connected_font(NonnullRefPtr<FontFaceState> font_face)
{
    web_font_face_set_remove_css_connected_font(this, font_face.ptr());
}

void FontFaceSet::synchronize_css_connected_font_order()
{
    web_font_face_set_synchronize_css_connected_font_order(this);
}

HTML::EnvironmentSettingsObject& FontFaceSet::relevant_settings_object()
{
    return *static_cast<HTML::EnvironmentSettingsObject*>(static_cast<GC::Cell*>(web_font_face_set_relevant_settings_object(this)));
}

void FontFaceSet::set_is_pending_on_the_environment(bool is_pending_on_the_environment)
{
    web_font_face_set_set_is_pending_on_the_environment(this, is_pending_on_the_environment);
}

void web_css_font_face_set_record_loading_fonts(void* raw_set, size_t count)
{
    if (!Core::StatsLog::the())
        return;
    auto& set = set_from_abi(raw_set);
    auto* window = as_if<HTML::Window>(set.relevant_settings_object().global_object_impl());
    if (!window || window->associated_document().fonts().ptr() != &set)
        return;
    set_rendering_pending(window->associated_document(), RenderingPendingReason::FontLoads, count);
}

void web_css_font_face_set_update_layout(void* set, bool skip_if_running)
{
    auto* window = as_if<HTML::Window>(set_from_abi(set).relevant_settings_object().global_object_impl());
    if (!window)
        return;
    auto& document = window->associated_document();
    if (!skip_if_running || !document.is_running_update_layout())
        document.update_layout(DOM::UpdateLayoutReason::FontFaceSetReady);
}

bool web_css_font_face_set_for_each_font_face_rule(void* set, void* context, void (*callback)(void*, u64, size_t))
{
    auto* window = as_if<HTML::Window>(set_from_abi(set).relevant_settings_object().global_object_impl());
    if (!window)
        return false;
    Vector<Parser::ValueParserFFI::NativeStyleSheet const*> sheets;
    window->associated_document().style_scope().for_each_active_css_style_sheet([&](StyleSheetState& sheet) {
        sheets.append(sheet.native_sheet().handle());
    });
    Parser::ValueParserFFI::rust_style_sheets_visit_font_face_rules(sheets.data(), sheets.size(), context, callback);
    return true;
}

void web_css_font_face_set_synchronize_font_computer(void* set, void* const* font_faces, size_t count)
{
    auto* window = as_if<HTML::Window>(set_from_abi(set).relevant_settings_object().global_object_impl());
    if (!window)
        return;
    Vector<NonnullRefPtr<FontFaceState>> states;
    states.ensure_capacity(count);
    for (size_t index = 0; index < count; ++index)
        states.unchecked_append(state_from_abi(font_faces[index]));
    window->associated_document().font_computer().synchronize_font_face_order(states);
}

}
