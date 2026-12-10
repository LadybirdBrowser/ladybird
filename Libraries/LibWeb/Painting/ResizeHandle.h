/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Weak.h>
#include <LibWeb/Painting/ChromeWidget.h>

namespace Web::Painting {

class ResizeHandle final : public ChromeWidget {
public:
    static NonnullRefPtr<ResizeHandle> create(Layout::NodeArena&, Compositing::RustFFI::NodeSlotId);

    virtual MouseAction handle_pointer_event(Utf16FlyString const& type, unsigned button, CSSPixelPoint visual_viewport_position) override;

    virtual Optional<CSS::CursorPredefined> cursor() const override;

private:
    ResizeHandle(Layout::NodeArena&, Compositing::RustFFI::NodeSlotId);

    // https://drafts.csswg.org/css-ui#resize
    struct ResizeAction {
        AK_ALLOC_WITH_KMALLOC;
        CSSPixelPoint pointer_down_origin;
        CSSPixelSize initial_border_box_size;
    };

    GC::Weak<DOM::Element> m_element;
    OwnPtr<ResizeAction> m_resize_action;
};

}
