/*
 * Copyright (c) 2021-2025, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2022-2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/CSSRule.h>
#include <LibWeb/CSS/CSSStyleSheet.h>
#include <LibWeb/CSS/MediaList.h>
#include <LibWeb/CSS/StyleComputeFFI.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Dump.h>
#include <LibWeb/HTML/Window.h>

namespace Web::CSS {

extern "C" {

// Defined in Bindings/Rust/src/css/exports.rs.
void* web_media_list_create(Parser::ValueParserFFI::MediaList const*);
void web_media_list_set_associated_style_sheet(void* list, void* sheet);
void web_media_list_set_associated_rule(void* list, void* rule);
Parser::ValueParserFFI::MediaList* web_media_list_share_native_list(void* list);
}

GC::Ref<MediaList> MediaList::create(RustMediaList const& media)
{
    return GC::Ref { *static_cast<MediaList*>(web_media_list_create(media.handle())) };
}

RustMediaList MediaList::share_native_list() const
{
    return RustMediaList { web_media_list_share_native_list(const_cast<MediaList*>(this)) };
}

void MediaList::set_associated_style_sheet(NonnullRefPtr<StyleSheetState> sheet)
{
    web_media_list_set_associated_style_sheet(this, &sheet->cssom_sheet());
}

void MediaList::set_associated_rule(GC::Ref<CSSRule> rule)
{
    web_media_list_set_associated_rule(this, rule.ptr());
}

MediaEnvironmentSnapshot::MediaEnvironmentSnapshot(DOM::Document const& document)
{
    auto window = document.window();
    if (!window)
        return;

    m_length_resolution_context = to_ffi_length_resolution_context_with_container_bases(
        Length::ResolutionContext::for_document(document), all_container_relative_length_units_mask);

    window->query_media_features(m_values.span());
}

MediaEnvironmentSnapshot MediaEnvironmentSnapshot::of_a_page_with_scripting()
{
    MediaEnvironmentSnapshot snapshot;
    Parser::ValueParserFFI::MediaFeatureEnvironment environment {
        .inner_width = 800,
        .inner_height = 600,
        .screen_width = 800,
        .screen_height = 600,
        .web_exposed_screen_width = 800,
        .web_exposed_screen_height = 600,
        .screen_shows_high_dynamic_range = false,
        .prefers_dark_color_scheme = false,
        .preferred_contrast = Parser::ValueParserFFI::PREFERRED_CONTRAST_NO_PREFERENCE,
        .prefers_reduced_motion = false,
        .device_pixel_ratio = 1,
        .scripting_is_enabled = true,
    };
    Parser::ValueParserFFI::rust_css_query_media_features(&environment, snapshot.m_values.data(), snapshot.m_values.size());
    return snapshot;
}

bool RustMediaList::evaluate(DOM::Document const& document) const
{
    MediaEnvironmentSnapshot environment { document };
    return Parser::ValueParserFFI::rust_media_list_evaluate(m_list, environment.ffi_environment(&document.steady_viewport_for_media_query_lists()));
}

void RustMediaList::dump(StringBuilder& builder, int indent_levels) const
{
    dump_indent(builder, indent_levels);
    builder.appendff("Media list ({}):\n", length());
    for (size_t index = 0; index < length(); ++index) {
        dump_indent(builder, indent_levels + 1);
        builder.appendff("Media query: `{}` (matches = {})\n", *item(index), Parser::ValueParserFFI::rust_media_list_item_matches(m_list, index));
    }
}

}
