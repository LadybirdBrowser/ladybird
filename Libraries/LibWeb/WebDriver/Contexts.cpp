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

static GC::Ptr<HTML::LocalNavigable> find_navigable_with_handle(StringView handle, bool should_be_top_level)
{
    for (auto& navigable : Web::HTML::all_local_navigables()) {
        if (navigable.is_top_level_traversable() != should_be_top_level)
            continue;

        if (window_handle(navigable) == handle)
            return navigable;
    }

    return {};
}

// https://w3c.github.io/webdriver/#dfn-deserialize-a-web-frame
// NB: Steps 1 and 2 are in Bindings/Rust/src/webdriver/json.rs, which passes the reference.
ErrorOr<GC::Ref<HTML::WindowProxy>, WebDriver::Error> deserialize_web_frame(StringView reference)
{
    // 3. Let browsing context be the browsing context whose window handle is reference, or null if no such browsing
    //    context exists.
    auto navigable = find_navigable_with_handle(reference, false);

    // 4. If browsing context is null or a top-level browsing context, return error with error code no such frame.
    // NOTE: We filtered on the top-level browsing context condition in the previous step.
    if (!navigable)
        return WebDriver::Error::from_code(WebDriver::ErrorCode::NoSuchFrame, "Could not locate frame"sv);

    // 5. Return success with data browsing context's associated window.
    return *navigable->active_window_proxy();
}

// https://w3c.github.io/webdriver/#dfn-deserialize-a-web-frame
// NB: Steps 1 and 2 are in Bindings/Rust/src/webdriver/json.rs, which passes the reference.
ErrorOr<GC::Ref<HTML::WindowProxy>, WebDriver::Error> deserialize_web_window(StringView reference)
{
    // 3. Let browsing context be the browsing context whose window handle is reference, or null if no such browsing
    //    context exists.
    auto navigable = find_navigable_with_handle(reference, true);

    // 4. If browsing context is null or not a top-level browsing context, return error with error code no such window.
    // NOTE: We filtered on the top-level browsing context condition in the previous step.
    if (!navigable)
        return WebDriver::Error::from_code(WebDriver::ErrorCode::NoSuchWindow, "Could not locate window"sv);

    // 5. Return success with data browsing context's associated window.
    return *navigable->active_window_proxy();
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
