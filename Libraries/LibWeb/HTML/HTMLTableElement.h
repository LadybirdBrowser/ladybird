/*
 * Copyright (c) 2020-2025, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/HTML/HTMLElement.h>

namespace Web::HTML {

class HTMLTableElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLTableElement, HTMLElement);

public:
    virtual ~HTMLTableElement() override;

    unsigned border() const;
    [[nodiscard]] Optional<u32> cellpadding() const;

private:
    explicit HTMLTableElement(DOM::RustMadePrefix);

    virtual bool is_presentational_hint(Utf16FlyString const&) const override;
    virtual void apply_presentational_hints(Vector<CSS::StyleProperty>&) const override;
    virtual void attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;
    Optional<u32> m_cellpadding;
};

}
