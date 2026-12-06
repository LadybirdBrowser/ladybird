/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/CSS/FontFaceState.h>

namespace Web::CSS {

class FontFace final : public Bindings::GCAllocatedWrappable {
    WEB_WRAPPABLE(FontFace, Bindings::GCAllocatedWrappable);
    GC_DECLARE_ALLOCATOR(FontFace);

public:
    using FontFaceSource = FontFaceState::FontFaceSource;

    [[nodiscard]] static GC::Ref<FontFace> create_for_constructor(HTML::EnvironmentSettingsObject&, Utf16String family, FontFaceSource source, Bindings::FontFaceDescriptors const&);
    [[nodiscard]] static GC::Ref<FontFace> create(FontFaceState&);

    FontFaceState& state() const { return m_state; }

    void set_font_display_time_for_testing(u32 milliseconds) { m_state->set_font_display_time_for_testing(milliseconds); }

private:
    explicit FontFace(FontFaceState&);
    virtual void visit_edges(GC::Cell::Visitor&) override;

    NonnullRefPtr<FontFaceState> m_state;
};

}
