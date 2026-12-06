/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Export.h>
#include <LibWeb/Internals/InternalsBase.h>
#include <LibWeb/WebDriver/JSON.h>

namespace Web::Internals {

class WEB_API WebUI final : public InternalsBase {
    WEB_WRAPPABLE(WebUI, InternalsBase);
    GC_DECLARE_ALLOCATOR(WebUI);

public:
    static GC::Ref<WebUI> create(HTML::Window&);

    virtual ~WebUI() override;

    GC::Ptr<HTML::BrowsingContext> browsing_context() const;
    void send_message(Utf16String const& name, void* context, WebDriver::JSONCloneSteps);

private:
    explicit WebUI(HTML::Window&);
};

}
