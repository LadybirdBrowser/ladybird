/*
 * Copyright (c) 2021-2025, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2022-2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/StyleEngineRustFFI.h>
#include <LibWeb/ValueParserRustFFI.h>

namespace Web::CSS {

// https://www.w3.org/TR/mediaqueries-5/#media-descriptor-table
// NB: libweb_rust answers each media feature, see Rust/src/css/media_features.rs.
static Parser::ValueParserFFI::MediaFeatureEnvironment media_feature_environment(HTML::Window const& window)
{
    auto const& document = window.associated_document();
    auto const& page = document.page();
    auto screen_area = page.client().screen_rect();
    auto web_exposed_screen_area = page.web_exposed_screen_area();
    auto viewport_rect = document.viewport_rect();

    // https://github.com/w3c/csswg-drafts/issues/7213
    // An SVG used as an image answers with the used `color-scheme` of the element referencing
    // it rather than with the page's preference, and the same image can be referenced twice on
    // one page with different answers.
    auto color_scheme = document.svg_image_color_scheme().value_or(page.preferred_color_scheme());
    VERIFY(color_scheme == PreferredColorScheme::Light || color_scheme == PreferredColorScheme::Dark);

    // NB: The browser resolves Auto from the platform's settings before a page sees it, so Auto only remains where
    //     nothing reads them, and answers as no preference.
    u8 preferred_contrast = Parser::ValueParserFFI::PREFERRED_CONTRAST_NO_PREFERENCE;
    if (page.preferred_contrast() == PreferredContrast::Less)
        preferred_contrast = Parser::ValueParserFFI::PREFERRED_CONTRAST_LESS;
    else if (page.preferred_contrast() == PreferredContrast::More)
        preferred_contrast = Parser::ValueParserFFI::PREFERRED_CONTRAST_MORE;

    return {
        .inner_width = window.inner_width(),
        .inner_height = window.inner_height(),
        .viewport = { .width = viewport_rect.width().to_double(), .height = viewport_rect.height().to_double() },
        .screen_width = screen_area.width().value(),
        .screen_height = screen_area.height().value(),
        .web_exposed_screen_width = web_exposed_screen_area.width().to_double(),
        .web_exposed_screen_height = web_exposed_screen_area.height().to_double(),
        .screen_shows_high_dynamic_range = page.client().screen_shows_high_dynamic_range(),
        .prefers_dark_color_scheme = color_scheme == PreferredColorScheme::Dark,
        .preferred_contrast = preferred_contrast,
        .prefers_reduced_motion = page.preferred_motion() == PreferredMotion::Reduce,
        .device_pixel_ratio = window.device_pixel_ratio(),
        .scripting_is_enabled = document.is_scripting_enabled(),
    };
}

bool StyleEngineFFI::web_css_media_features(DOM::Node const* document, Parser::ValueParserFFI::MediaFeatureEnvironment* features)
{
    auto window = as<DOM::Document>(*document).window();
    if (!window)
        return false;
    *features = media_feature_environment(*window);
    return true;
}

}
