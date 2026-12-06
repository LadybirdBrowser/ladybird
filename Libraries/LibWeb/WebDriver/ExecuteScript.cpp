/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2024, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibGC/Timer.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/WebDriver/ExecuteScript.h>
#include <LibWeb/WebDriver/JSON.h>

namespace Web::WebDriver {

extern "C" {

// Defined in Bindings/Rust/src/webdriver/execute_script.rs.
void web_webdriver_execute_script(HTML::BrowsingContext const&, HTML::EnvironmentSettingsObject&, ReadonlyBytes body, GC::Cell& arguments, bool is_async, GC::Timer&, OnScriptComplete&);

HTML::EnvironmentSettingsObject* web_webdriver_active_window_settings(HTML::BrowsingContext const&);
void web_webdriver_complete_script(GC::Timer&, OnScriptComplete&, bool rejected, void* context, JSONCloneSteps);
}

HTML::EnvironmentSettingsObject* web_webdriver_active_window_settings(HTML::BrowsingContext const& browsing_context)
{
    return &HTML::relevant_settings_object(*browsing_context.active_document()->window());
}

void web_webdriver_complete_script(GC::Timer& timer, OnScriptComplete& on_complete, bool rejected, void* context, JSONCloneSteps steps)
{
    if (timer.is_timed_out())
        return;
    timer.stop();

    // 11. If promise is fulfilled with value v, let result be JSON clone with session and v, and return success with
    //     data result.
    // 12. If promise is rejected with reason r, let result be JSON clone with session and r, and return error with
    //     error code javascript error and data result.
    on_complete.function()([&]() -> Response {
        auto response = json_clone(context, steps);
        if (rejected && !response.is_error())
            response = Error::from_code(ErrorCode::JavascriptError, "Script returned an error"sv, response.release_value());
        return response;
    });
}

static GC::Ref<GC::Timer> execute_a_script(HTML::BrowsingContext const& browsing_context, String body, GC::Ref<GC::Cell> arguments, Optional<u64> const& timeout_ms, GC::Ref<OnScriptComplete> on_complete, bool is_async)
{
    auto const* document = browsing_context.active_document();

    // 5. Let timer be a new timer.
    auto timer = GC::Heap::the().allocate<GC::Timer>();

    // 6. If timeout is not null:
    if (timeout_ms.has_value()) {
        // 1. Start the timer with timer and timeout.
        timer->start(timeout_ms.value(), GC::create_function(GC::Heap::the(), GC::captures(on_complete), [](auto& on_complete) {
            // 10. If promise is still pending and timer's timeout fired flag is set, return error with error code script
            //     timeout.
            on_complete->function()([]() -> Response {
                return Error::from_code(ErrorCode::ScriptTimeoutError, "Script timed out"sv);
            });
        }));
    }

    // NB: The Rust bindings run steps 7 to 9, and complete the execution once its promise settles.
    web_webdriver_execute_script(browsing_context, document->relevant_settings_object(), body.bytes(), *arguments, is_async, *timer, *on_complete);

    return timer;
}

// https://w3c.github.io/webdriver/#execute-script
GC::Ref<GC::Timer> execute_script(HTML::BrowsingContext const& browsing_context, String body, GC::Ref<GC::Cell> arguments, Optional<u64> const& timeout_ms, GC::Ref<OnScriptComplete> on_complete)
{
    return execute_a_script(browsing_context, move(body), arguments, timeout_ms, on_complete, false);
}

// https://w3c.github.io/webdriver/#execute-async-script
GC::Ref<GC::Timer> execute_async_script(HTML::BrowsingContext const& browsing_context, String body, GC::Ref<GC::Cell> arguments, Optional<u64> const& timeout_ms, GC::Ref<OnScriptComplete> on_complete)
{
    return execute_a_script(browsing_context, move(body), arguments, timeout_ms, on_complete, true);
}

}
