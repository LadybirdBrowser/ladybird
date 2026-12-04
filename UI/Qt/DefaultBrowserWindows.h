/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/Optional.h>
#include <LibWebView/DefaultBrowser.h>

namespace Ladybird {

class DefaultBrowserWindows final : public WebView::DefaultBrowser {
public:
    DefaultBrowserWindows();

    virtual void refresh() override;
    virtual void make_default(Function<void(WebView::MakeDefaultBrowserResult const&)> on_complete) override;

private:
    bool prog_id_opens_this_browser() const;
    bool is_registered_for_this_browser() const;
    ErrorOr<void> ask_windows_to_make_this_the_default();

    Optional<ByteString> m_executable_path;
};

}
