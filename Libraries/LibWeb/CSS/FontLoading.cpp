/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Noncopyable.h>
#include <LibGC/Root.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Platform/ThreadPoolWork.h>
#include <LibWeb/SVG/SVGDecodedImageData.h>

namespace Web::CSS {

struct FontUnpackingState;

extern "C" {
// Defined in Bindings/Rust/src/css/font_loader.rs.
void web_css_font_unpacking_run(FontUnpackingState*);
void web_css_font_unpacking_finish(FontUnpackingState*, GC::Cell*);
void web_css_font_unpacking_destroy(FontUnpackingState*);

// Called by Bindings/Rust/src/css/font_loader.rs.
void web_css_unpack_font_on_thread_pool(FontUnpackingState*, DOM::Document*, GC::Cell*);
}

namespace {

class FontUnpacking {
    AK_MAKE_NONCOPYABLE(FontUnpacking);

public:
    explicit FontUnpacking(FontUnpackingState* state)
        : m_state(state)
    {
    }

    FontUnpacking(FontUnpacking&& other)
        : m_state(exchange(other.m_state, nullptr))
    {
    }

    ~FontUnpacking() { web_css_font_unpacking_destroy(m_state); }

    void run() { web_css_font_unpacking_run(m_state); }
    void finish(GC::Cell& cell) && { web_css_font_unpacking_finish(exchange(m_state, nullptr), &cell); }

private:
    FontUnpackingState* m_state { nullptr };
};

}

void web_css_unpack_font_on_thread_pool(FontUnpackingState* state, DOM::Document* document, GC::Cell* cell)
{
    auto unpack = [unpacking = FontUnpacking { state }]() mutable {
        unpacking.run();
        return move(unpacking);
    };
    Platform::run_on_thread_pool<FontUnpacking>(move(unpack), [document = GC::make_root(document), cell = GC::make_root(cell)](FontUnpacking unpacking) {
        // NB: The data comes back outside any task, so an SVG image's document isn't the one its shared window
        //     is associated with anymore. Restore it, so the font load updates and repaints that document.
        auto svg_image_document_scope = SVG::ScopedSVGImageDocument::create_if_needed(document.ptr(), SVG::ScopedSVGImageDocument::FrameRequests::RouteToCurrentImage);
        move(unpacking).finish(*cell);
    });
}

}
