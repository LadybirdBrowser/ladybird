/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/WindowEventHandlers.h>

namespace Web::HTML {

// NOTE: This element is marked as obsolete, but is still listed as required by the specification.
class HTMLFrameSetElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLFrameSetElement, HTMLElement);
    friend struct DOM::RustElementObjectHooks;

public:
    // Gives the style engine what layout and painting need from this element's attributes and children.
    void publish_layout_data() const;
    void layout_data_changed();

private:
    explicit HTMLFrameSetElement(DOM::VtableProbe);
    virtual ~HTMLFrameSetElement() override = default;

    virtual void attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;
    virtual void children_changed(ChildrenChangedMetadata const&) override;

    void own_layout_data_changed();
    u32 frame_border_thickness() const;
};

}
