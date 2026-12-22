/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Root.h>
#include <LibGfx/Font/Typeface.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Platform/ThreadPoolWork.h>
#include <LibWeb/SVG/SVGDecodedImageData.h>

namespace Web::CSS {

// OPTIMIZATION: Decompressing a WOFF2 font of up to 128 KiB takes about a millisecond. That is less than the main
//               thread may take to pick up the result of a decompression on the thread pool, as that waits for whatever
//               task is running then.
static constexpr size_t maximum_size_of_woff2_font_to_decompress_on_main_thread = 128 * KiB;

using LoadFontCallback = void (*)(GC::Cell*, Gfx::Typeface const*, ReadonlyBytes error_message);

// Declared in Bindings/Rust/src/css/font_loader.rs.
extern "C" void web_css_load_font(ReadonlyBytes data, DOM::Document*, GC::Cell*, LoadFontCallback on_complete);

static void complete_font_load(GC::Cell* cell, LoadFontCallback on_complete, ErrorOr<NonnullRefPtr<Gfx::Typeface>> const& typeface)
{
    if (typeface.is_error()) {
        auto error_message = MUST(String::formatted("{}", typeface.error()));
        on_complete(cell, nullptr, error_message.bytes());
        return;
    }
    on_complete(cell, typeface.value().ptr(), {});
}

// https://drafts.csswg.org/css-fonts-4/#fetch-a-font
// 2. ISSUE: Load a font from stream according to its type.
// NB: The type is the one the data has, whatever the response's Content-Type says.
void web_css_load_font(ReadonlyBytes data, DOM::Document* document, GC::Cell* cell, LoadFontCallback on_complete)
{
    if (!data.starts_with("wOF2"sv.bytes()) || data.size() <= maximum_size_of_woff2_font_to_decompress_on_main_thread) {
        complete_font_load(cell, on_complete, Gfx::Typeface::try_load_from_temporary_memory(data));
        return;
    }

    // NB: Copying the data fails only when out of memory.
    auto unpack = [data = MUST(ByteBuffer::copy(data))] { return Gfx::Typeface::unpack_font_file(data); };
    Platform::run_on_thread_pool<ErrorOr<Core::AnonymousBuffer>>(move(unpack), [document = GC::make_root(document), cell = GC::make_root(cell), on_complete](auto font_data) {
        // NB: The data comes back outside any task, so an SVG image's document isn't the one its shared window
        //     is associated with anymore. Restore it, so the font load updates and repaints that document.
        auto svg_image_document_scope = SVG::ScopedSVGImageDocument::create_if_needed(document.ptr(), SVG::ScopedSVGImageDocument::FrameRequests::RouteToCurrentImage);
        if (font_data.is_error())
            complete_font_load(cell.ptr(), on_complete, font_data.release_error());
        else
            complete_font_load(cell.ptr(), on_complete, Gfx::Typeface::try_load_from_anonymous_buffer(font_data.release_value()));
    });
}

}
