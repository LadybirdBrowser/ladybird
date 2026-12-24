/*
 * Copyright (c) 2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonObject.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/WebDriver/Contexts.h>

namespace Web::WebDriver {

// https://w3c.github.io/webdriver/#dfn-web-window-identifier
static constexpr auto WEB_WINDOW_IDENTIFIER = "window-fcc6-11e5-b4f8-330a88ab9d7f"sv;

// https://w3c.github.io/webdriver/#dfn-web-frame-identifier
static constexpr auto WEB_FRAME_IDENTIFIER = "frame-075b-4da1-b6ba-e579c2d3230a"sv;

// NB: Only a top-level browsing context has a window handle, and another process may host the one of a frame. The id
//     of a frame's navigable identifies the frame instead.
static String window_handle(HTML::LocalNavigable const& navigable)
{
    if (navigable.is_top_level_traversable())
        return as<HTML::LocalTraversableNavigable>(navigable).window_handle().to_utf8();
    return MUST(String::formatted("{}-{}", navigable.id().namespace_id, navigable.id().local_id));
}

// https://w3c.github.io/webdriver/#dfn-windowproxy-reference-object
JsonObject window_proxy_reference_object(HTML::WindowProxy const& window)
{
    // 1. Let identifier be the web window identifier if the associated browsing context of window is a top-level browsing context.
    //    Otherwise let it be the web frame identifier.

    // NOTE: We look at the active browsing context's active document's node navigable instead.
    //      Because a Browsing context's top-level traversable is this navigable's top level traversable.
    //      Ref: https://html.spec.whatwg.org/multipage/document-sequences.html#bc-traversable
    auto browsing_context = window.associated_browsing_context();
    VERIFY(browsing_context);
    auto navigable = browsing_context->active_document()->navigable();

    auto identifier = navigable->is_top_level_traversable()
        ? WEB_WINDOW_IDENTIFIER
        : WEB_FRAME_IDENTIFIER;

    // 2. Return a JSON Object initialized with the following properties:
    JsonObject object;

    // identifier
    //    Associated window handle of the window’s browsing context.
    object.set(identifier, window_handle(*navigable));

    return object;
}

extern "C" HTML::WindowProxy* web_webdriver_window_proxy_with_handle(ReadonlyBytes handle, bool is_window);

// NB: The associated window of the browsing context with the window handle, which is a top-level one if `is_window`, and
//     not one otherwise.
HTML::WindowProxy* web_webdriver_window_proxy_with_handle(ReadonlyBytes handle, bool is_window)
{
    for (auto& navigable : HTML::all_local_navigables()) {
        if (navigable.is_top_level_traversable() == is_window && window_handle(navigable) == StringView { handle })
            return navigable.active_window_proxy().ptr();
    }
    return nullptr;
}

// https://w3c.github.io/webdriver/#dfn-no-longer-open
ErrorOr<void, WebDriver::Error> ensure_browsing_context_is_open(GC::Ptr<HTML::BrowsingContext> browsing_context)
{
    // A browsing context is said to be no longer open if its navigable has been destroyed.
    if (!browsing_context || browsing_context->has_navigable_been_destroyed())
        return Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::NoSuchWindow, "Window not found"sv);
    return {};
}

}
