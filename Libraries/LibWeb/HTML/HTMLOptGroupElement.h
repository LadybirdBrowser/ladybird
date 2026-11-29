/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Export.h>
#include <LibWeb/HTML/HTMLElement.h>

namespace Web::HTML {

class WEB_API HTMLOptGroupElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLOptGroupElement, HTMLElement);
    friend struct DOM::RustElementObjectHooks;

private:
    explicit HTMLOptGroupElement(DOM::VtableProbe);
    virtual ~HTMLOptGroupElement() override = default;

    virtual void attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;
};

}
