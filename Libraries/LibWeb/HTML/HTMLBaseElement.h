/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16View.h>
#include <LibWeb/HTML/HTMLElement.h>

namespace Web::HTML {

class HTMLBaseElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLBaseElement, HTMLElement);
    friend struct DOM::RustElementObjectHooks;

public:
    Utf16String href() const;
    void set_href(Utf16View href);

private:
    explicit HTMLBaseElement(DOM::VtableProbe);
    virtual ~HTMLBaseElement() override = default;

    // NB: These forward to the steps of the class that libweb_rust has, see Rust/src/html/base.rs.
    virtual void inserted() override;
    virtual void removed_from(IsSubtreeRoot, Node* old_ancestor, Node& old_root) override;
    virtual void moved_from(IsSubtreeRoot, GC::Ptr<DOM::Node> old_ancestor) override;
};

}
