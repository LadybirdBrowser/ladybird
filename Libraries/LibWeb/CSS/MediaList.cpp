/*
 * Copyright (c) 2021-2025, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2022-2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/RustMediaList.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Dump.h>
#include <LibWeb/HTML/Window.h>

namespace Web::CSS {

MediaEnvironmentSnapshot::MediaEnvironmentSnapshot(DOM::Document const& document)
{
    auto window = document.window();
    if (!window)
        return;

    m_features = window->media_feature_environment();
}

MediaEnvironmentSnapshot MediaEnvironmentSnapshot::of_a_page_with_scripting()
{
    MediaEnvironmentSnapshot snapshot;
    snapshot.m_features = Parser::ValueParserFFI::MediaFeatureEnvironment {
        .inner_width = 800,
        .inner_height = 600,
        .viewport = { .width = 800, .height = 600 },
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
