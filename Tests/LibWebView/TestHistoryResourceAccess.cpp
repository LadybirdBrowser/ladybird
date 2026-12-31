/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <LibCore/File.h>
#include <LibCore/System.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibTest/TestCase.h>
#include <LibWebView/CanonicalTraversable.h>

namespace {

void write_page(ByteString const& path, StringView title)
{
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Write));
    MUST(file->write_until_depleted(ByteString::formatted("<!DOCTYPE html><title>{}</title>", title)));
}

bool shows(WebView::ViewImplementation& view, StringView title)
{
    return Test::spin_until([&] { return view.title() == title && !view.is_loading(); });
}

bool shows_an_error_page(WebView::ViewImplementation& view)
{
    return Test::spin_until([&] { return !view.is_loading() && view.traversable().active_document().is_the_browsers_own(); });
}

NonnullOwnPtr<WebView::HeadlessWebView> restore(WebView::ViewImplementation& view)
{
    auto restored = Test::create_view();
    MUST(restored->restore_session_history_from_snapshot(view.session_history_snapshot()));
    return restored;
}

}

TEST_CASE(a_file_that_went_missing_loads_once_it_is_back)
{
    Test::HeadlessTestEnvironment environment { "TestHistoryResourceAccess"sv };
    auto app = TRY_OR_FAIL(environment.create_application<Test::HeadlessApplication>());
    Test::TemporaryDirectory directory { "TestHistoryResourceAccess"sv };
    auto path = directory.path().append("page.html"sv).string();
    write_page(path, "first"sv);
    auto view = Test::create_view();

    view->load_from_browser_ui(URL::create_with_file_scheme(path).release_value());
    EXPECT(shows(*view, "first"sv));
    TRY_OR_FAIL(Core::System::unlink(path));
    view->reload();
    EXPECT(shows_an_error_page(*view));

    auto restored = restore(*view);
    EXPECT(shows_an_error_page(*restored));
    write_page(path, "second"sv);
    view->reload();
    EXPECT(shows(*view, "second"sv));
    restored->reload();
    EXPECT(shows(*restored, "second"sv));
}

TEST_CASE(a_pdf_file_reloads)
{
    Test::HeadlessTestEnvironment environment { "TestHistoryResourceAccess"sv };
    auto app = TRY_OR_FAIL(environment.create_application<Test::HeadlessApplication>());
    Test::TemporaryDirectory directory { "TestHistoryResourceAccess"sv };
    auto path = directory.path().append("document.pdf"sv).string();
    auto file = TRY_OR_FAIL(Core::File::open(path, Core::File::OpenMode::Write));
    TRY_OR_FAIL(file->write_until_depleted("%PDF-1.0\n"sv));
    file->close();
    auto view = Test::create_view();

    view->load_from_browser_ui(URL::create_with_file_scheme(path).release_value());
    EXPECT(Test::spin_until([&] { return !view->is_loading() && view->traversable().active_document().isolation_key() == WebView::IsolationKey { WebView::IsolationKey::LocalFiles {} }; }));
    auto first_document = view->traversable().active_document().id();
    view->reload();
    EXPECT(Test::spin_until([&] { return view->traversable().active_document().id() != first_document; }));
    EXPECT(view->traversable().active_document().isolation_key() == WebView::IsolationKey { WebView::IsolationKey::LocalFiles {} });
}
