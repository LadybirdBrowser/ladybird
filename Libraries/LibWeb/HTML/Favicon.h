/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2021, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2023, Srikavin Ramkumar <me@srikavin.me>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibCore/Forward.h>
#include <LibGC/Cell.h>
#include <LibGC/Root.h>
#include <LibGfx/Forward.h>
#include <LibURL/URL.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/CSS/PreferredColorScheme.h>
#include <LibWebCommon/MimeSniff/MimeType.h>

namespace Web::HTML {

class WEB_API Favicon final : public GC::Cell {
    GC_CELL(Favicon, GC::Cell);
    GC_DECLARE_ALLOCATOR(Favicon);

public:
    static GC::Ref<Favicon> create(URL::URL, NonnullRefPtr<Gfx::Bitmap const>, GC::Ptr<DecodedImageData> svg_image = {}, CSS::PreferredColorScheme svg_color_scheme = CSS::PreferredColorScheme::Auto);
    virtual ~Favicon() override;

    // The type of the icon is told from response_url where there is no MIME type.
    static NonnullRefPtr<Core::Promise<GC::Root<Favicon>>> decode(ReadonlyBytes, URL::URL icon_url, URL::URL const& response_url, Optional<MimeSniff::MimeType> const&, GC::Ref<DOM::Document>);
    static RefPtr<Gfx::Bitmap const> rasterize_svg(DecodedImageData const&, CSS::PreferredColorScheme);

    URL::URL const& url() const { return m_url; }
    Gfx::Bitmap const& bitmap() const { return m_bitmap; }
    bool is_svg() const { return !!m_svg_image; }

    // The loaded icon of the link element, where it has the icon keyword.
    static GC::Ptr<Favicon> of_link_element(HTMLLinkElement const&);

    // An SVG favicon is rasterized in the page's preferred color scheme. Returns whether the bitmap changed.
    bool update_svg_for_color_scheme(CSS::PreferredColorScheme);

private:
    Favicon(URL::URL, NonnullRefPtr<Gfx::Bitmap const>, GC::Ptr<DecodedImageData> svg_image, CSS::PreferredColorScheme svg_color_scheme);

    virtual void visit_edges(Cell::Visitor&) override;

    URL::URL m_url;
    NonnullRefPtr<Gfx::Bitmap const> m_bitmap;
    GC::Ptr<DecodedImageData> m_svg_image;
    CSS::PreferredColorScheme m_svg_color_scheme { CSS::PreferredColorScheme::Auto };
};

void load_fallback_favicon_if_needed(GC::Ref<DOM::Document>);

}
