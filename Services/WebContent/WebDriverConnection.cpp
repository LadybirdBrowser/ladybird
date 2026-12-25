/*
 * Copyright (c) 2022, Florent Castelli <florent.castelli@gmail.com>
 * Copyright (c) 2022-2025, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2022, Tobias Christiansen <tobyase@serenityos.org>
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2022-2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/LexicalPath.h>
#include <AK/Time.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibCore/File.h>
#include <LibGC/Heap.h>
#include <LibGC/Timer.h>
#include <LibHTTP/Cookie/Cookie.h>
#include <LibHTTP/Cookie/ParsedCookie.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentObserver.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/Position.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/HTMLFrameElement.h>
#include <LibWeb/HTML/HTMLIFrameElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/NavigationObserver.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/Loader/FileRequest.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Platform/Timer.h>
#include <LibWeb/WebDriver/Commands.h>
#include <LibWeb/WebDriver/Contexts.h>
#include <LibWeb/WebDriver/ElementReference.h>
#include <LibWeb/WebDriver/JSON.h>
#include <LibWeb/WebDriver/Properties.h>
#include <LibWeb/WebDriver/Screenshot.h>
#include <LibWeb/WebDriver/UserPrompt.h>
#include <LibWebCommon/Bindings/CSS.h>
#include <LibWebCommon/HTML/SelectedFile.h>
#include <LibWebCommon/WebDriver/Screenshot.h>
#include <WebContent/PageClient.h>
#include <WebContent/WebDriverConnection.h>

namespace WebContent {

// NB: This is used in the callbacks of commands, which take the connection they run for as `connection`.
#define WEBDRIVER_TRY(expression)                                                                    \
    ({                                                                                               \
        /* Ignore -Wshadow to allow nesting the macro. */                                            \
        AK_IGNORE_DIAGNOSTIC("-Wshadow",                                                             \
            auto&& _temporary_result = (expression));                                                \
        static_assert(!::AK::Detail::IsLvalueReference<decltype(_temporary_result.release_value())>, \
            "Do not return a reference from a fallible expression");                                 \
        if (_temporary_result.is_error()) [[unlikely]] {                                             \
            connection->driver_execution_complete({ _temporary_result.release_error() });            \
            return;                                                                                  \
        }                                                                                            \
        _temporary_result.release_value();                                                           \
    })

// https://w3c.github.io/webdriver/#dfn-serialized-cookie
static JsonValue serialize_cookie(HTTP::Cookie::Cookie const& cookie)
{
    JsonObject serialized_cookie;
    serialized_cookie.set("name"sv, cookie.name);
    serialized_cookie.set("value"sv, cookie.value);
    serialized_cookie.set("path"sv, cookie.path);
    serialized_cookie.set("domain"sv, cookie.domain);
    serialized_cookie.set("secure"sv, cookie.secure);
    serialized_cookie.set("httpOnly"sv, cookie.http_only);
    if (cookie.persistent)
        serialized_cookie.set("expiry"sv, cookie.expiry_time.seconds_since_epoch()); // Must not be set if omitted when adding a cookie.
    serialized_cookie.set("sameSite"sv, HTTP::Cookie::same_site_to_string(cookie.same_site));

    return serialized_cookie;
}

static JsonValue serialize_rect(Gfx::IntRect const& rect)
{
    JsonObject serialized_rect = {};
    serialized_rect.set("x"sv, rect.x());
    serialized_rect.set("y"sv, rect.y());
    serialized_rect.set("width"sv, rect.width());
    serialized_rect.set("height"sv, rect.height());

    return serialized_rect;
}

static Gfx::IntRect compute_window_rect(Web::Page const& page)
{
    return {
        page.window_position().x(),
        page.window_position().y(),
        page.window_size().width(),
        page.window_size().height()
    };
}

// https://w3c.github.io/webdriver/#dfn-scrolls-into-view
static void scroll_element_into_view(Web::DOM::Element& element)
{
    // 1. Let options be the following ScrollIntoViewOptions:
    // "behavior"
    //     "instant"
    // Logical scroll position "block"
    //     "end"
    // Logical scroll position "inline"
    //     "nearest"
    // 2. Run Function.[[Call]](scrollIntoView, options) with element as the this value.
    Web::DOM::scroll_element_into_view(element, Web::Bindings::ScrollBehavior::Instant, Web::Bindings::ScrollLogicalPosition::End, Web::Bindings::ScrollLogicalPosition::Nearest);
}

NonnullRefPtr<WebDriverConnection> WebDriverConnection::create(PageClient& page_client)
{
    // Allow pop-ups, or otherwise /window/new won't be able to open a new tab.
    page_client.page().set_should_block_pop_ups(false);

    return adopt_ref(*new WebDriverConnection(page_client));
}

WebDriverConnection::WebDriverConnection(PageClient& page_client)
    : m_page_client(page_client)
{
    page_client.page().set_is_webdriver_active(true);
}

void WebDriverConnection::driver_execution_complete(Web::WebDriver::Response response)
{
    if (!m_current_command_id.has_value())
        return;

    m_pending_window_rect_requests = 0;

    m_current_command_id.clear();
    auto on_complete = exchange(m_on_command_complete, nullptr);
    on_complete->function()(move(response));
}

GC::Ref<GC::Function<void(Web::WebDriver::Response)>> WebDriverConnection::complete_with_the_result()
{
    return GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr()), [](auto& connection, Web::WebDriver::Response result) {
        if (connection)
            connection->driver_execution_complete(move(result));
    });
}

// Step 9 of https://w3c.github.io/webdriver/#element-click and those after it.
GC::Ref<GC::Function<void(Web::WebDriver::Response)>> WebDriverConnection::complete_after_navigation()
{
    return GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr()), [](auto& connection, Web::WebDriver::Response result) {
        if (!connection)
            return;
        if (result.is_error()) {
            connection->driver_execution_complete(move(result));
            return;
        }

        // 9. Wait until the user agent event loop has spun enough times to process the DOM events generated by the
        //    previous step.
        // FIXME: 10. Perform implementation-defined steps to allow any navigations triggered by the click to start.

        // 11. Try to wait for navigation to complete.
        // FIXME: 12. Try to run the post-navigation checks.
        // 13. Return success with data null.
        connection->wait_for_navigation_to_complete(connection->complete_with_the_result());
    });
}

// Steps 8.5 to 8.8 of https://w3c.github.io/webdriver/#dfn-element-send-keys for a file input.
void WebDriverConnection::select_files(u64 command_id, Web::HTML::HTMLInputElement& input_element, StringView paths)
{
    // 5. Verify that each file given by the user exists. If any do not, return error with error code invalid argument.
    // 6. Complete implementation specific steps equivalent to setting the selected files on the input element. If
    //    multiple is true files are be appended to element's selected files.
    // NB: Each file is opened in the unsandboxed UI process, because the WebContent sandbox blocks this
    //     process from opening arbitrary paths. The UI process opens only the files listed in the command's text.
    auto read_files_and_apply_selection = [connection = make_weak_ptr(), command_id, input_element = GC::make_root(input_element)](this auto const& self, Vector<String> paths, size_t index, Vector<Web::HTML::SelectedFile> selected_files) -> void {
        if (!connection)
            return;
        if (index < paths.size()) {
            auto path = paths[index].to_byte_string();

            Web::FileRequest file_request(path, [connection, self, paths = move(paths), index, selected_files = move(selected_files), path](ErrorOr<Core::Handle> file_descriptor_or_error) mutable {
                if (!connection)
                    return;
                Optional<i64> last_modified;
                auto contents_or_error = [&]() -> ErrorOr<ByteBuffer> {
                    auto opened_file = TRY(Core::File::adopt_handle(TRY(file_descriptor_or_error), Core::File::OpenMode::Read));
                    last_modified = Web::HTML::SelectedFile::last_modified_time_of_file(opened_file->handle());
                    return opened_file->read_until_eof();
                }();

                if (contents_or_error.is_error()) {
                    connection->driver_execution_complete(Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::InvalidArgument, MUST(String::formatted("'{}' does not exist", path))));
                    return;
                }

                selected_files.append(Web::HTML::SelectedFile {
                    Utf16String::from_utf8(LexicalPath::basename(path)),
                    contents_or_error.release_value(),
                    last_modified });
                self(move(paths), index + 1, move(selected_files));
            });

            connection->m_page_client->request_file_for_webdriver(command_id, move(file_request));
            return;
        }

        Web::HTML::input_did_select_files(*input_element, selected_files, Web::HTML::MultipleHandling::Append);

        // 7. Fire these events in order on element:
        //     1. input
        //     2. change
        // NOTE: These events are fired synchronously by `input_did_select_files`.
        connection->driver_execution_complete(JsonValue {});
    };

    read_files_and_apply_selection(MUST(MUST(String::from_utf8(paths)).split('\n')), 0, {});

    // 8. Return success with data null.
}

GC::Ref<Web::WebDriver::SelectFiles> WebDriverConnection::select_files_for_command()
{
    return GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr(), *m_current_command_id), [](auto& connection, auto command_id, Web::HTML::HTMLInputElement& input_element, StringView paths) {
        if (connection)
            connection->select_files(command_id, input_element, paths);
    });
}

void WebDriverConnection::run_command(u64 command_id, Optional<Web::HTML::CrossProcessId> navigable_id, String const& name, JsonValue payload, Vector<String> arguments, Optional<Compositing::ScreenshotRequestId> screenshot_request_id, GC::Ref<GC::Function<void(Web::WebDriver::Response)>> on_complete)
{
    VERIFY(!m_current_command_id.has_value());
    m_current_command_id = command_id;
    m_on_command_complete = on_complete;

    auto& page = m_page_client->page();
    GC::Ptr<Web::HTML::Navigable> navigable = navigable_id.has_value() ? page.navigable_with_id(*navigable_id) : GC::Ptr { page.top_level_traversable() };
    auto* local_navigable = as_if<Web::HTML::LocalNavigable>(navigable.ptr());
    m_current_browsing_context = local_navigable ? local_navigable->active_browsing_context() : nullptr;

    // https://w3c.github.io/webdriver/#dfn-no-longer-open
    // A browsing context is said to be no longer open if its navigable has been destroyed.
    if (!m_current_browsing_context) {
        // https://w3c.github.io/webdriver/#dfn-wait-for-navigation-to-complete
        // 2. If the current browsing context is no longer open, return success with data null.
        if (name == "wait_for_navigation"sv) {
            driver_execution_complete(JsonValue {});
            return;
        }

        driver_execution_complete(Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::NoSuchWindow, "Window not found"sv));
        return;
    }

    auto argument = [&](size_t index) {
        return index < arguments.size() ? arguments[index] : String {};
    };

    struct Dispatch {
        enum class Completes : u8 {
            Now,
            Later,
        };
        Completes completes;
        Web::WebDriver::Response response;
    };

    auto asynchronous = [](Web::WebDriver::Response response) -> Dispatch {
        if (response.is_error())
            return { Dispatch::Completes::Now, move(response) };
        return { Dispatch::Completes::Later, JsonValue {} };
    };
    auto synchronous = [](Web::WebDriver::Response response) -> Dispatch {
        return { Dispatch::Completes::Now, move(response) };
    };

    auto result = [&]() -> Dispatch {
        if (name == "close_window"sv)
            return asynchronous(close_window());
        if (name == "new_window"sv)
            return asynchronous(new_window(move(payload)));
        if (name == "switch_to_frame"sv)
            return asynchronous(switch_to_frame(move(payload)));
        if (name == "get_window_rect"sv)
            return asynchronous(get_window_rect());
        if (name == "set_window_rect"sv)
            return asynchronous(set_window_rect(move(payload)));
        if (name == "maximize_window"sv)
            return asynchronous(maximize_window());
        if (name == "minimize_window"sv)
            return asynchronous(minimize_window());
        if (name == "fullscreen_window"sv)
            return asynchronous(fullscreen_window());
        if (name == "crash_current_page"sv) {
            crash_current_page();
            return synchronous(JsonValue {});
        }
        if (name == "get_all_cookies"sv)
            return asynchronous(get_all_cookies());
        if (name == "get_named_cookie"sv)
            return asynchronous(get_named_cookie(argument(0)));
        if (name == "add_cookie"sv)
            return asynchronous(add_cookie(move(payload)));
        if (name == "delete_cookie"sv)
            return asynchronous(delete_cookie(argument(0)));
        if (name == "delete_all_cookies"sv)
            return asynchronous(delete_all_cookies());
        if (name == "dismiss_alert"sv)
            return asynchronous(dismiss_alert());
        if (name == "accept_alert"sv)
            return asynchronous(accept_alert());
        if (name == "get_alert_text"sv)
            return synchronous(get_alert_text());
        if (name == "send_alert_text"sv)
            return synchronous(send_alert_text(move(payload)));
        if (name == "take_screenshot"sv)
            return asynchronous(take_screenshot(screenshot_request_id));
        if (name == "take_element_screenshot"sv)
            return asynchronous(take_element_screenshot(argument(0), screenshot_request_id));
        if (name == "print_page"sv)
            return synchronous(print_page(move(payload)));
        if (name == "ensure_top_level_browsing_context_is_open"sv)
            return synchronous(ensure_top_level_browsing_context_is_open());
        if (name == "wait_for_navigation"sv)
            return asynchronous(wait_for_navigation());

        auto reference = argument(0);
        auto property_name = argument(1);
        Web::WebDriver::Command command {
            .name = name,
            .parameters = payload,
            .reference = reference,
            .property_name = property_name,
            .timeouts = m_timeouts_configuration,
            .strict_file_interactability = m_strict_file_interactability,
        };
        Web::WebDriver::run_command(current_browsing_context(), command, select_files_for_command(), name == "element_click"sv ? complete_after_navigation() : complete_with_the_result());
        return asynchronous(JsonValue {});
    }();

    if (result.completes == Dispatch::Completes::Now)
        driver_execution_complete(move(result.response));
}

void WebDriverConnection::set_session_config(Web::WebDriver::PageLoadStrategy page_load_strategy, bool strict_file_interactability, JsonValue const& timeouts)
{
    m_page_load_strategy = page_load_strategy;
    m_strict_file_interactability = strict_file_interactability;

    m_timeouts_configuration = {};
    if (timeouts.is_object())
        MUST(Web::WebDriver::json_deserialize_as_a_timeouts_configuration_into(timeouts, m_timeouts_configuration));
}

void WebDriverConnection::visit_edges(GC::Cell::Visitor& visitor)
{
    visitor.visit(m_page_client);
    visitor.visit(m_on_command_complete);
    visitor.visit(m_current_browsing_context);
    visitor.visit(m_document_observer);
    visitor.visit(m_navigation_observer);
    visitor.visit(m_navigation_timer);
}

void WebDriverConnection::crash_current_page()
{
    Core::deferred_invoke([] {
        VERIFY_NOT_REACHED();
    });
}

// 11.2 Close Window, https://w3c.github.io/webdriver/#dfn-close-window
Web::WebDriver::Response WebDriverConnection::close_window()
{
    // 1. If the current top-level browsing context is no longer open, return error with error code no such window.
    TRY(ensure_current_top_level_browsing_context_is_open());

    // 2. Handle any user prompts and return its value if it is an error.
    handle_any_user_prompts(GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr()), [](auto& connection) {
        if (!connection)
            return;
        // 3. Close the current top-level browsing context.
        // FIXME: Spec issue: Closing browsing contexts is no longer a spec concept, we must instead close the top-level
        //        traversable. We must also do so asynchronously, as the implementation will spin the event loop in some
        //        steps. If a user dialog is open in another window within this agent, the event loop will be paused, and
        //        those spins will hang. So we must return control to the client, who can deal with the dialog.
        Web::HTML::queue_a_task(Web::HTML::Task::Source::Unspecified, nullptr, nullptr, GC::create_function(connection->current_top_level_browsing_context()->heap(), GC::captures(connection), [](auto& connection) {
            if (!connection)
                return;
            // The page can close this window on its own before this task runs, and a closed
            // context has no document or navigable left to reach its traversable through.
            if (connection->ensure_current_top_level_browsing_context_is_open().is_error())
                return;
            as<Web::HTML::LocalTraversableNavigable>(*connection->m_page_client->page().top_level_traversable()).close_top_level_traversable(Web::HTML::LocalTraversableNavigable::PromptToUnload::No);
        }));

        connection->driver_execution_complete(JsonValue {});
    }));

    return JsonValue {};
}

// 11.5 New Window, https://w3c.github.io/webdriver/#dfn-new-window
Web::WebDriver::Response WebDriverConnection::new_window(JsonValue payload)
{
    // 1. If the implementation does not support creating new top-level browsing contexts, return error with error code unsupported operation.

    // 2. If the current top-level browsing context is no longer open, return error with error code no such window.
    TRY(ensure_current_top_level_browsing_context_is_open());

    // 3. Handle any user prompts and return its value if it is an error.
    handle_any_user_prompts(GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr(), move(payload)), [](auto& connection, auto& payload) {
        if (!connection)
            return;
        // 4. Let type hint be the result of getting the property "type" from the parameters argument.
        if (!payload.is_object()) {
            connection->driver_execution_complete(Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::InvalidArgument, "Payload is not a JSON object"sv));
            return;
        }

        // FIXME: Actually use this value to decide between an OS window or tab.
        auto type_hint = payload.as_object().get("type"sv);
        if (type_hint.has_value() && !type_hint->is_null() && !type_hint->is_string()) {
            connection->driver_execution_complete(Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::InvalidArgument, "Payload property `type` is not null or a string"sv));
            return;
        }

        // 5. Create a new top-level browsing context by running the window open steps with url set to "about:blank",
        //    target set to the empty string, and features set to "noopener" and the user agent configured to create a new
        //    browsing context. This must be done without invoking the focusing steps for the created browsing context. If
        //    type hint has the value "tab", and the implementation supports multiple browsing context in the same OS
        //    window, the new browsing context should share an OS window with the current browsing context. If type hint
        //    is "window", and the implementation supports multiple browsing contexts in separate OS windows, the
        //    created browsing context should be in a new OS window. In all other cases the details of how the browsing
        //    context is presented to the user are implementation defined.
        auto* active_window = connection->current_browsing_context().active_window();
        VERIFY(active_window);

        Web::HTML::TemporaryExecutionContext execution_context { active_window->associated_document().relevant_settings_object() };
        auto target_navigable = Web::HTML::Window::open_window("about:blank"_utf16, {}, "noopener"_utf16);
        if (!target_navigable) {
            connection->driver_execution_complete(Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::UnsupportedOperation, "Unable to create a top-level traversable"sv));
            return;
        }

        // 6. Let handle be the associated window handle of the newly created window.
        auto handle = as<Web::HTML::LocalTraversableNavigable>(*target_navigable->traversable_navigable()).window_handle().to_utf8();

        // 7. Let type be "tab" if the newly created window shares an OS-level window with the current browsing context, or "window" otherwise.
        auto type = "tab"sv;

        // 8. Let result be a new JSON Object initialized with:
        JsonObject result;
        result.set("handle"sv, JsonValue { handle });
        result.set("type"sv, JsonValue { type });

        // 9. Return success with data result.
        connection->driver_execution_complete({ move(result) });
    }));

    return JsonValue {};
}

// 11.6 Switch To Frame, https://w3c.github.io/webdriver/#dfn-switch-to-frame
Web::WebDriver::Response WebDriverConnection::switch_to_frame(JsonValue payload)
{
    // 1. Let id be the result of getting the property "id" from parameters.
    if (!payload.is_object() || !payload.as_object().has("id"sv))
        return Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::InvalidArgument, "Payload doesn't have property `id`"sv);

    auto id = payload.as_object().get("id"sv).release_value();

    // 2. If id is not null, a Number object, or an Object that represents a web element, return error with error code invalid argument.
    if (!id.is_null() && !id.is_number() && !Web::WebDriver::represents_a_web_element(id))
        return Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::InvalidArgument, "Payload property `id` is not null, a number, or a web element"sv);

    // 3. Run the substeps of the first matching condition:

    // -> id is null
    if (id.is_null()) {
        // 1. If session's current top-level browsing context is no longer open, return error with error code no such window.
        TRY(ensure_current_top_level_browsing_context_is_open());

        // 2. Try to handle any user prompts with session.
        handle_any_user_prompts(GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr()), [](auto& connection) {
            if (!connection)
                return;
            // 3. Set the current browsing context with session and session's current top-level browsing context.
            connection->set_current_browsing_context(connection->m_page_client->page().top_level_traversable());

            connection->driver_execution_complete(JsonValue {});
        }));
    }

    // -> id is a Number object
    else if (id.is_number()) {
        // 1. If id is less than 0 or greater than 2^16 – 1, return error with error code invalid argument.
        auto id_value = id.get_integer<u16>();

        if (!id_value.has_value())
            return Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::InvalidArgument, MUST(String::formatted("Frame ID {} is invalid", id)));

        // 2. If session's current browsing context is no longer open, return error with error code no such window.
        TRY(ensure_current_browsing_context_is_open());

        // 3. Try to handle any user prompts with session.
        handle_any_user_prompts(GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr(), *id_value), [](auto& connection, auto& id) {
            if (!connection)
                return;
            Web::HTML::TemporaryExecutionContext execution_context { connection->current_browsing_context().active_document()->relevant_settings_object() };

            // 4. Let window be the associated window of session's current browsing context's active document.
            auto window = connection->current_browsing_context().active_document()->window();

            // 5. If id is not a supported property index of window, return error with error code no such frame.
            // NB: The supported property indices of a WindowProxy are those of the document-tree child navigables of
            //     its Window's associated Document, whose [[GetOwnProperty]] gives their active WindowProxy.
            auto children = window->associated_document().document_tree_child_navigables();
            GC::Ptr<Web::HTML::WindowProxy> child_window;
            if (id < children.size())
                child_window = children[id]->active_window_proxy();
            if (!child_window) {
                connection->driver_execution_complete(Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::NoSuchFrame, MUST(String::formatted("Frame ID {} not found", id))));
                return;
            }

            // 6. Let child window be the WindowProxy object obtained by calling window.[[GetOwnProperty]] (id).

            // 7. Set the current browsing context with session and child window's browsing context.
            auto child_navigable = child_window->navigable();
            if (!child_navigable) {
                connection->driver_execution_complete(Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::NoSuchFrame, MUST(String::formatted("Frame ID {} not found", id))));
                return;
            }
            connection->set_current_browsing_context(*child_navigable);

            connection->driver_execution_complete(JsonValue {});
        }));
    }

    // -> id represents a web element
    else if (id.is_object()) {
        auto element_id = Web::WebDriver::extract_web_element_reference(id.as_object());

        // 1. If session's current browsing context is no longer open, return error with error code no such window.
        TRY(ensure_current_browsing_context_is_open());

        // 2. Try to handle any user prompts with session.
        handle_any_user_prompts(GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr(), move(element_id)), [](auto& connection, auto& element_id) {
            if (!connection)
                return;
            // 3. Let element be the result of trying to get a known element with session and id.
            auto element = WEBDRIVER_TRY(Web::WebDriver::get_known_element(connection->current_browsing_context(), element_id));

            // 4. If element is not a frame or iframe element, return error with error code no such frame.
            if (!is<Web::HTML::HTMLFrameElement>(*element) && !is<Web::HTML::HTMLIFrameElement>(*element)) {
                connection->driver_execution_complete(Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::NoSuchFrame, "element is not a frame"sv));
                return;
            }

            // 5. Set the current browsing context with session and element's content navigable's active browsing context.
            auto& navigable_container = static_cast<Web::HTML::NavigableContainer&>(*element);
            auto content_navigable = Web::HTML::content_navigable(navigable_container);
            if (!content_navigable) {
                connection->driver_execution_complete(Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::NoSuchFrame, "element has no content navigable"sv));
                return;
            }
            connection->set_current_browsing_context(*content_navigable);

            connection->driver_execution_complete(JsonValue {});
        }));
    }

    // FIXME: 4. Update any implementation-specific state that would result from the user selecting session's current browsing context for interaction, without altering OS-level focus.

    // 5. Return success with data null
    return JsonValue {};
}

// 11.8.1 Get Window Rect, https://w3c.github.io/webdriver/#dfn-get-window-rect
Web::WebDriver::Response WebDriverConnection::get_window_rect()
{
    // 1. If the current top-level browsing context is no longer open, return error with error code no such window.
    TRY(ensure_current_top_level_browsing_context_is_open());

    // 2. Handle any user prompts and return its value if it is an error.
    handle_any_user_prompts(GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr()), [](auto& connection) {
        if (!connection)
            return;
        // 3. Return success with data set to the WindowRect object for the current top-level browsing context.
        auto serialized_rect = serialize_rect(compute_window_rect(connection->current_top_level_browsing_context()->page()));
        connection->driver_execution_complete(move(serialized_rect));
    }));

    return JsonValue {};
}

// 11.8.2 Set Window Rect, https://w3c.github.io/webdriver/#dfn-set-window-rect
Web::WebDriver::Response WebDriverConnection::set_window_rect(JsonValue payload)
{
    if (!payload.is_object())
        return Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::InvalidArgument, "Payload is not a JSON object"sv);

    auto const& properties = payload.as_object();

    auto resolve_property = [](auto name, auto const& property, double min, double max) -> ErrorOr<Optional<double>, Web::WebDriver::Error> {
        if (property.is_null())
            return OptionalNone {};

        auto value = property.get_double_with_precision_loss();
        if (!value.has_value())
            return Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::InvalidArgument, MUST(String::formatted("Property '{}' is not a Number", name)));
        if (*value < min)
            return Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::InvalidArgument, MUST(String::formatted("Property '{}' value {} exceeds the minimum allowed value {}", name, *value, min)));
        if (*value > max)
            return Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::InvalidArgument, MUST(String::formatted("Property '{}' value {} exceeds the maximum allowed value {}", name, *value, max)));

        return value;
    };

    // 1. Let width be the result of getting a property named width from the parameters argument, else let it be null.
    auto width_property = properties.get("width"sv).value_or(JsonValue());

    // 2. Let height be the result of getting a property named height from the parameters argument, else let it be null.
    auto height_property = properties.get("height"sv).value_or(JsonValue());

    // 3. Let x be the result of getting a property named x from the parameters argument, else let it be null.
    auto x_property = properties.get("x"sv).value_or(JsonValue());

    // 4. Let y be the result of getting a property named y from the parameters argument, else let it be null.
    auto y_property = properties.get("y"sv).value_or(JsonValue());

    // 5. If width or height is neither null nor a Number from 0 to 2^31 − 1, return error with error code invalid argument.
    auto width = TRY(resolve_property("width"sv, width_property, 0, NumericLimits<i32>::max()));
    auto height = TRY(resolve_property("height"sv, height_property, 0, NumericLimits<i32>::max()));

    // 6. If x or y is neither null nor a Number from −(2^31) to 2^31 − 1, return error with error code invalid argument.
    auto x = TRY(resolve_property("x"sv, x_property, NumericLimits<i32>::min(), NumericLimits<i32>::max()));
    auto y = TRY(resolve_property("y"sv, y_property, NumericLimits<i32>::min(), NumericLimits<i32>::max()));

    // 7. If the remote end does not support the Set Window Rect command for the current top-level browsing context for any reason, return error with error code unsupported operation.

    // 8. If the current top-level browsing context is no longer open, return error with error code no such window.
    TRY(ensure_current_top_level_browsing_context_is_open());

    // 9. Handle any user prompts and return its value if it is an error.
    handle_any_user_prompts(GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr(), x, y, width, height), [](auto& connection, auto& x, auto& y, auto& width, auto& height) {
        if (!connection)
            return;
        // 10. Fully exit fullscreen.
        connection->current_top_level_browsing_context()->active_document()->fully_exit_fullscreen();

        // 11. Restore the window.
        connection->restore_the_window(GC::create_function(connection->current_top_level_browsing_context()->heap(), GC::captures(connection, x, y, width, height), [](auto& connection, auto& x, auto& y, auto& width, auto& height) {
            if (!connection)
                return;
            auto& page = connection->current_top_level_browsing_context()->page();

            // 11. If width and height are not null:
            if (width.has_value() && height.has_value()) {
                // a. Set the width, in CSS pixels, of the operating system window containing the current top-level browsing context, including any browser chrome and externally drawn window decorations to a value that is as close as possible to width.
                // b. Set the height, in CSS pixels, of the operating system window containing the current top-level browsing context, including any browser chrome and externally drawn window decorations to a value that is as close as possible to height.
                page.client().page_did_request_resize_window({ *width, *height }, connection->window_rect_completion());
            }

            // 12. If x and y are not null:
            if (x.has_value() && y.has_value()) {
                // a. Run the implementation-specific steps to set the position of the operating system level window containing the current top-level browsing context to the position given by the x and y coordinates.
                page.client().page_did_request_reposition_window({ *x, *y }, connection->window_rect_completion());
            }

            if (connection->m_pending_window_rect_requests == 0)
                connection->driver_execution_complete(serialize_rect(compute_window_rect(page)));
        }));
    }));

    // 14. Return success with data set to the WindowRect object for the current top-level browsing context.
    return JsonValue {};
}

// 11.8.3 Maximize Window, https://w3c.github.io/webdriver/#dfn-maximize-window
Web::WebDriver::Response WebDriverConnection::maximize_window()
{
    // 1. If the remote end does not support the Maximize Window command for the current top-level browsing context for any reason, return error with error code unsupported operation.

    // 2. If the current top-level browsing context is no longer open, return error with error code no such window.
    TRY(ensure_current_top_level_browsing_context_is_open());

    // 3. Handle any user prompts and return its value if it is an error.
    handle_any_user_prompts(GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr()), [](auto& connection) {
        if (!connection)
            return;
        // 4. Fully exit fullscreen.
        connection->current_top_level_browsing_context()->active_document()->fully_exit_fullscreen();

        // 5. Restore the window.
        connection->restore_the_window(GC::create_function(connection->current_top_level_browsing_context()->heap(), GC::captures(connection), [](auto& connection) {
            if (!connection)
                return;
            // 6. Maximize the window of the current top-level browsing context.
            connection->maximize_the_window();
        }));
    }));

    // 7. Return success with data set to the WindowRect object for the current top-level browsing context.
    return JsonValue {};
}

// 11.8.4 Minimize Window, https://w3c.github.io/webdriver/#minimize-window
Web::WebDriver::Response WebDriverConnection::minimize_window()
{
    // 1. If the remote end does not support the Minimize Window command for the current top-level browsing context for any reason, return error with error code unsupported operation.

    // 2. If the current top-level browsing context is no longer open, return error with error code no such window.
    TRY(ensure_current_top_level_browsing_context_is_open());

    // 3. Handle any user prompts and return its value if it is an error.
    handle_any_user_prompts(GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr()), [](auto& connection) {
        if (!connection)
            return;
        // 4. Fully exit fullscreen.
        connection->current_top_level_browsing_context()->active_document()->fully_exit_fullscreen();

        // 5. Iconify the window.
        connection->iconify_the_window(GC::create_function(connection->current_top_level_browsing_context()->heap(), GC::captures(connection), [](auto& connection) {
            if (!connection)
                return;
            auto& page = connection->current_top_level_browsing_context()->page();
            connection->driver_execution_complete(serialize_rect(compute_window_rect(page)));
        }));
    }));

    // 6. Return success with data set to the WindowRect object for the current top-level browsing context.
    return JsonValue {};
}

// 11.8.5 Fullscreen Window, https://w3c.github.io/webdriver/#dfn-fullscreen-window
Web::WebDriver::Response WebDriverConnection::fullscreen_window()
{
    // 1. If the remote end does not support fullscreen return error with error code unsupported operation.

    // 2. If the current top-level browsing context is no longer open, return error with error code no such window.
    TRY(ensure_current_top_level_browsing_context_is_open());

    // 3. Handle any user prompts and return its value if it is an error.
    handle_any_user_prompts(GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr()), [](auto& connection) {
        if (!connection)
            return;
        // 4. Restore the window.
        connection->restore_the_window(GC::create_function(connection->current_top_level_browsing_context()->heap(), GC::captures(connection), [](auto& connection) {
            if (!connection)
                return;
            auto* document = connection->current_top_level_browsing_context()->active_document();

            Web::HTML::TemporaryExecutionContext execution_context { document->relevant_settings_object(), Web::HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };

            // 5. Call fullscreen an element with session's current top-level browsing context's active document's
            //    document element.
            // FIXME: Spec issue: invoking "fullscreen an element" would not actually fullscreen the document.
            //        https://github.com/w3c/webdriver/issues/1888
            auto promise = Web::WebIDL::create_promise_for(document->relevant_settings_object());
            document->document_element()->request_fullscreen(promise, Web::DOM::FullscreenRequester::WebDriver);

            auto on_settled = GC::create_function(GC::Heap::the(), GC::captures(connection, document), [](auto& connection, auto& document) {
                if (!connection)
                    return;
                connection->driver_execution_complete(serialize_rect(compute_window_rect(document->page())));
            });
            Web::WebIDL::react_to_promise(promise, on_settled, on_settled);
        }));
    }));

    // 6. Return success with data set to the WindowRect object for the current top-level browsing context.
    return JsonValue {};
}

// 14.1 Get All Cookies, https://w3c.github.io/webdriver/#dfn-get-all-cookies
Web::WebDriver::Response WebDriverConnection::get_all_cookies()
{
    // 1. If the current browsing context is no longer open, return error with error code no such window.
    TRY(ensure_current_browsing_context_is_open());

    // 2. Handle any user prompts, and return its value if it is an error.
    handle_any_user_prompts(GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr()), [](auto& connection) {
        if (!connection)
            return;
        // 3. Let cookies be a new JSON List.
        JsonArray cookies;

        // 4. For each cookie in all associated cookies of the current browsing context’s active document:
        auto* document = connection->current_browsing_context().active_document();

        for (auto const& cookie : connection->current_browsing_context().page().client().page_did_request_all_cookies_webdriver(document->url())) {
            // 1. Let serialized cookie be the result of serializing cookie.
            auto serialized_cookie = serialize_cookie(cookie);

            // 2. Append serialized cookie to cookies
            cookies.must_append(move(serialized_cookie));
        }

        // 5. Return success with data cookies.
        connection->driver_execution_complete({ move(cookies) });
    }));

    return JsonValue {};
}

// 14.2 Get Named Cookie, https://w3c.github.io/webdriver/#dfn-get-named-cookie
Web::WebDriver::Response WebDriverConnection::get_named_cookie(String name)
{
    // 1. If the current browsing context is no longer open, return error with error code no such window.
    TRY(ensure_current_browsing_context_is_open());

    // 2. Handle any user prompts, and return its value if it is an error.
    handle_any_user_prompts(GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr(), name), [](auto& connection, auto& name) {
        if (!connection)
            return;
        // 3. If the url variable name is equal to a cookie’s cookie name amongst all associated cookies of the current browsing context’s active document, return success with the serialized cookie as data.
        auto* document = connection->current_browsing_context().active_document();

        if (auto cookie = connection->current_browsing_context().page().client().page_did_request_named_cookie(document->url(), name); cookie.has_value()) {
            auto serialized_cookie = serialize_cookie(*cookie);
            connection->driver_execution_complete(move(serialized_cookie));
            return;
        }

        // 4. Otherwise, return error with error code no such cookie.
        connection->driver_execution_complete(Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::NoSuchCookie, MUST(String::formatted("Cookie '{}' not found", name))));
    }));

    return JsonValue {};
}

// 14.3 Add Cookie, https://w3c.github.io/webdriver/#dfn-adding-a-cookie
Web::WebDriver::Response WebDriverConnection::add_cookie(JsonValue payload)
{
    // 1. Let data be the result of getting a property named cookie from the parameters argument.
    auto const& data = *TRY(Web::WebDriver::get_property<JsonObject const*>(payload, "cookie"sv));

    // 2. If data is not a JSON Object with all the required (non-optional) JSON keys listed in the table for cookie conversion, return error with error code invalid argument.
    // NOTE: This validation is performed in subsequent steps.

    // 3. If the current browsing context is no longer open, return error with error code no such window.
    TRY(ensure_current_browsing_context_is_open());

    // 4. Handle any user prompts, and return its value if it is an error.
    handle_any_user_prompts(GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr(), move(const_cast<JsonObject&>(data))), [](auto& connection, auto& data) {
        if (!connection)
            return;
        connection->driver_execution_complete(connection->add_cookie_impl(data));
    }));

    return JsonValue {};
}

Web::WebDriver::Response WebDriverConnection::add_cookie_impl(JsonObject const& data)
{
    auto* document = current_browsing_context().active_document();

    // 5. If the current browsing context’s document element is a cookie-averse Document object, return error with
    //    error code invalid cookie domain.
    if (document->is_cookie_averse())
        return Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::InvalidCookieDomain, "Document is cookie-averse"sv);

    // 6. If cookie name or cookie value is null, cookie domain is not equal to the current browsing context’s active
    //    document’s domain, cookie secure only or cookie HTTP only are not boolean types, or cookie expiry time is not
    //    an integer type, or it less than 0 or greater than the maximum safe integer, return error with error code
    //    invalid argument.
    // NOTE: This validation is either performed in subsequent steps.

    // 7. Create a cookie in the cookie store associated with the active document’s address using cookie name name, cookie value value, and an attribute-value list of the following cookie concepts listed in the table for cookie conversion from data:
    HTTP::Cookie::ParsedCookie cookie {};
    cookie.name = TRY(Web::WebDriver::get_property(data, "name"sv));
    cookie.value = TRY(Web::WebDriver::get_property(data, "value"sv));

    // Cookie path
    //     The value if the entry exists, otherwise "/".
    if (data.has("path"sv))
        cookie.path = TRY(Web::WebDriver::get_property(data, "path"sv));
    else
        cookie.path = "/"_string;

    // Cookie domain
    //     The value if the entry exists, otherwise the current browsing context’s active document’s URL domain.
    // NOTE: The otherwise case is handled by the CookieJar
    if (data.has("domain"sv)) {
        auto domain = TRY(Web::WebDriver::get_property(data, "domain"sv));

        // NB: Clients conventionally send parent-domain cookies with a leading '.', which the Set-Cookie parser
        //     would strip. Strip it here as well, since the cookie store never sees a leading dot.
        if (domain.starts_with_bytes("."sv))
            domain = MUST(domain.substring_from_byte_offset(1));

        // FIXME: Spec issue: We must return InvalidCookieDomain for invalid domains, rather than InvalidArgument.
        // https://github.com/w3c/webdriver/issues/1570
        auto document_domain = document->origin().effective_domain().map([](auto const& host) { return host.serialize(); }).value_or({});
        if (!HTTP::Cookie::domain_matches(document_domain, domain))
            return Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::InvalidCookieDomain, "Cookie domain does not match document domain"sv);

        cookie.domain = move(domain);
    }

    // Cookie secure only
    //     The value if the entry exists, otherwise false.
    if (data.has("secure"sv))
        cookie.secure_attribute_present = TRY(Web::WebDriver::get_property<bool>(data, "secure"sv));

    // Cookie HTTP only
    //     The value if the entry exists, otherwise false.
    if (data.has("httpOnly"sv))
        cookie.http_only_attribute_present = TRY(Web::WebDriver::get_property<bool>(data, "httpOnly"sv));

    // Cookie expiry time
    //     The value if the entry exists, otherwise leave unset to indicate that this is a session cookie.
    if (data.has("expiry"sv)) {
        auto expiry = TRY(Web::WebDriver::get_property<i64>(data, "expiry"sv));
        cookie.expiry_time_from_expires_attribute = UnixDateTime::from_seconds_since_epoch(expiry);
    }

    // Cookie same site
    //     The value if the entry exists, otherwise leave unset to indicate that no same site policy is defined.
    if (data.has("sameSite"sv)) {
        auto same_site = TRY(Web::WebDriver::get_property(data, "sameSite"sv));
        cookie.same_site_attribute = HTTP::Cookie::same_site_from_string(same_site);

        if (cookie.same_site_attribute == HTTP::Cookie::SameSite::Default)
            return Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::InvalidArgument, "Invalid same-site attribute"sv);
    }

    current_browsing_context().page().client().page_did_set_cookie({}, document->url(), cookie, HTTP::Cookie::Source::Http);

    // If there is an error during this step, return error with error code unable to set cookie.
    // NOTE: This probably should only apply to the actual setting of the cookie in the Browser, which cannot fail in our case.

    // 8. Return success with data null.
    return JsonValue {};
}

// 14.4 Delete Cookie, https://w3c.github.io/webdriver/#dfn-delete-cookie
Web::WebDriver::Response WebDriverConnection::delete_cookie(String name)
{
    // 1. If the current browsing context is no longer open, return error with error code no such window.
    TRY(ensure_current_browsing_context_is_open());

    // 2. Handle any user prompts, and return its value if it is an error.
    handle_any_user_prompts(GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr(), name), [](auto& connection, auto& name) {
        if (!connection)
            return;
        // 3. Delete cookies using the url variable name parameter as the filter argument.
        connection->delete_cookies(name);

        // 4. Return success with data null.
        connection->driver_execution_complete(JsonValue {});
    }));

    return JsonValue {};
}

// 14.5 Delete All Cookies, https://w3c.github.io/webdriver/#dfn-delete-all-cookies
Web::WebDriver::Response WebDriverConnection::delete_all_cookies()
{
    // 1. If the current browsing context is no longer open, return error with error code no such window.
    TRY(ensure_current_browsing_context_is_open());

    // 2. Handle any user prompts, and return its value if it is an error.
    handle_any_user_prompts(GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr()), [](auto& connection) {
        if (!connection)
            return;
        // 3. Delete cookies, giving no filtering argument.
        connection->delete_cookies();

        // 4. Return success with data null.
        connection->driver_execution_complete(JsonValue {});
    }));

    return JsonValue {};
}

// 16.1 Dismiss Alert, https://w3c.github.io/webdriver/#dismiss-alert
Web::WebDriver::Response WebDriverConnection::dismiss_alert()
{
    // 1. If the current top-level browsing context is no longer open, return error with error code no such window.
    TRY(ensure_current_top_level_browsing_context_is_open());

    // 2. If there is no current user prompt, return error with error code no such alert.
    if (!current_browsing_context().page().has_pending_dialog())
        return Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::NoSuchAlert, "No user dialog is currently open"sv);

    // 3. Dismiss the current user prompt.
    current_browsing_context().page().dismiss_dialog(GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr()), [](auto& connection) {
        if (!connection)
            return;
        connection->driver_execution_complete(JsonValue {});
    }));

    // 4. Return success with data null.
    return JsonValue {};
}

// 16.2 Accept Alert, https://w3c.github.io/webdriver/#accept-alert
Web::WebDriver::Response WebDriverConnection::accept_alert()
{
    // 1. If the current top-level browsing context is no longer open, return error with error code no such window.
    TRY(ensure_current_top_level_browsing_context_is_open());

    // 2. If there is no current user prompt, return error with error code no such alert.
    if (!current_browsing_context().page().has_pending_dialog())
        return Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::NoSuchAlert, "No user dialog is currently open"sv);

    // 3. Accept the current user prompt.
    current_browsing_context().page().accept_dialog(GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr()), [](auto& connection) {
        if (!connection)
            return;
        connection->driver_execution_complete(JsonValue {});
    }));

    // 4. Return success with data null.
    return JsonValue {};
}

// 16.3 Get Alert Text, https://w3c.github.io/webdriver/#get-alert-text
Web::WebDriver::Response WebDriverConnection::get_alert_text()
{
    // 1. If the current top-level browsing context is no longer open, return error with error code no such window.
    TRY(ensure_current_top_level_browsing_context_is_open());

    // 2. If there is no current user prompt, return error with error code no such alert.
    if (!current_browsing_context().page().has_pending_dialog())
        return Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::NoSuchAlert, "No user dialog is currently open"sv);

    // 3. Let message be the text message associated with the current user prompt, or otherwise be null.
    auto const& message = current_browsing_context().page().pending_dialog_text();

    // 4. Return success with data message.
    if (message.has_value())
        return JsonValue { message->to_utf8() };
    return JsonValue {};
}

// 16.4 Send Alert Text, https://w3c.github.io/webdriver/#send-alert-text
Web::WebDriver::Response WebDriverConnection::send_alert_text(JsonValue payload)
{
    // 1. Let text be the result of getting the property "text" from parameters.
    // 2. If text is not a String, return error with error code invalid argument.
    auto text = TRY(Web::WebDriver::get_property(payload, "text"sv));

    // 3. If the current top-level browsing context is no longer open, return error with error code no such window.
    TRY(ensure_current_top_level_browsing_context_is_open());

    // 4. If there is no current user prompt, return error with error code no such alert.
    if (!current_browsing_context().page().has_pending_dialog())
        return Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::NoSuchAlert, "No user dialog is currently open"sv);

    // 5. Run the substeps of the first matching current user prompt:
    switch (current_browsing_context().page().pending_dialog()) {
    // -> alert
    // -> confirm
    case Web::Page::PendingDialog::Alert:
    case Web::Page::PendingDialog::Confirm:
        // Return error with error code element not interactable.
        return Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::ElementNotInteractable, "Only prompt dialogs may receive text"sv);

    // -> prompt
    case Web::Page::PendingDialog::Prompt:
        // Do nothing.
        break;

    // -> Otherwise
    case Web::Page::PendingDialog::BeforeUnload:
    case Web::Page::PendingDialog::None:
        // Return error with error code unsupported operation.
        return Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::UnsupportedOperation, "Unknown dialog type"sv);
    }

    // 6. Perform user agent dependent steps to set the value of current user prompt’s text field to text.
    current_browsing_context().page().client().page_did_request_set_prompt_text(Utf16String::from_utf8(text));

    // 7. Return success with data null.
    return JsonValue {};
}

static Web::WebDriver::Error no_screenshot_requested()
{
    return Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::UnableToCaptureScreen, "The Browser did not ask for a screenshot"sv);
}

// 17.1 Take Screenshot, https://w3c.github.io/webdriver/#take-screenshot
Web::WebDriver::Response WebDriverConnection::take_screenshot(Optional<Compositing::ScreenshotRequestId> request_id)
{
    if (!request_id.has_value())
        return no_screenshot_requested();

    // 1. If session's current top-level browsing context is no longer open, return error with error code no such window.
    TRY(ensure_current_top_level_browsing_context_is_open());

    // FIXME: Spec issue: We must handle user prompts in this endpoint, just like we do in Take Element Screenshot.
    // https://github.com/w3c/webdriver/issues/1678
    handle_any_user_prompts(GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr(), *request_id), [](auto& connection, auto& request_id) {
        if (!connection)
            return;
        auto* document = connection->current_top_level_browsing_context()->active_document();
        auto window = document->window();

        // 2. When the user agent is next to run the animation frame callbacks:
        window->add_animation_frame_steps(GC::create_function(GC::Heap::the(), GC::captures(connection, request_id), [](auto& connection, auto& request_id, double) {
            if (!connection)
                return;
            // a. Let root rect be session's current top-level browsing context's document element's rectangle.
            // AD-HOC: Other engines take a screenshot of the whole viewport, which the tests of this command expect. The
            //         document element's rectangle can be narrower than the viewport or start inside it, as it does in a
            //         document whose principal writing mode is vertical, and would crop the screenshot to it. An empty
            //         rectangle at the origin of the viewport makes the steps below paint all of the viewport.
            Gfx::IntRect root_rect;

            // b. Let screenshot result be the result of trying to call draw a bounding box from the framebuffer, given root rect as an argument.
            Web::WebDriver::draw_bounding_box_from_the_framebuffer(*connection->current_top_level_browsing_context(), root_rect, request_id, [connection](auto region_or_error) mutable {
                if (!connection)
                    return;
                if (region_or_error.is_error()) {
                    connection->driver_execution_complete(region_or_error.release_error());
                    return;
                }

                // c. Let canvas be a canvas element of screenshot result's data.
                // d. Let encoding result be the result of trying encoding a canvas as Base64 canvas.
                // e. Let encoded string be encoding result's data.
                // 3. Return success with data encoded string.
                // NB: The Browser draws the canvas and encodes it, from the framebuffer region answered with here.
                connection->driver_execution_complete(Web::WebDriver::serialize_framebuffer_region(region_or_error.release_value()));
            });
        }));
        document->page().client().request_frame();
    }));

    return JsonValue {};
}

// 17.2 Take Element Screenshot, https://w3c.github.io/webdriver/#dfn-take-element-screenshot
Web::WebDriver::Response WebDriverConnection::take_element_screenshot(String element_id, Optional<Compositing::ScreenshotRequestId> request_id)
{
    if (!request_id.has_value())
        return no_screenshot_requested();

    // 1. If session's current browsing context is no longer open, return error with error code no such window.
    TRY(ensure_current_browsing_context_is_open());

    // 2. Try to handle any user prompts with session.
    handle_any_user_prompts(GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr(), element_id, *request_id), [](auto& connection, auto& element_id, auto& request_id) {
        if (!connection)
            return;
        auto* document = connection->current_browsing_context().active_document();
        auto window = document->window();

        // 3. Let element be the result of trying to get a known element with session and URL variables["element id"].
        auto element = WEBDRIVER_TRY(Web::WebDriver::get_known_element(connection->current_browsing_context(), element_id));

        // 4. Scroll into view the element.
        scroll_element_into_view(element);

        // 5. When the user agent is next to run the animation frame callbacks:
        window->add_animation_frame_steps(GC::create_function(GC::Heap::the(), GC::captures(connection, element, request_id), [](auto& connection, auto& element, auto& request_id, double) {
            if (!connection)
                return;
            // a. Let element rect be element's rectangle.
            // NB: The framebuffer is the viewport, so the rectangle is the element's bounding client rect, which is
            //     relative to the viewport rather than to the document.
            auto bounding_rect = Web::WebDriver::bounding_client_rect(*element);
            Gfx::IntRect element_rect {
                static_cast<int>(bounding_rect.x()),
                static_cast<int>(bounding_rect.y()),
                static_cast<int>(bounding_rect.width()),
                static_cast<int>(bounding_rect.height())
            };

            // b. Let screenshot result be the result of trying to call draw a bounding box from the framebuffer, given element rect as an argument.
            Web::WebDriver::draw_bounding_box_from_the_framebuffer(connection->current_browsing_context(), element_rect, request_id, [connection](auto region_or_error) mutable {
                if (!connection)
                    return;
                if (region_or_error.is_error()) {
                    connection->driver_execution_complete(region_or_error.release_error());
                    return;
                }

                // c. Let canvas be a canvas element of screenshot result's data.
                // d. Let encoding result be the result of trying encoding a canvas as Base64 canvas.
                // e. Let encoded string be encoding result's data.
                // 6. Return success with data encoded string.
                // NB: The Browser draws the canvas and encodes it, from the framebuffer region answered with here.
                connection->driver_execution_complete(Web::WebDriver::serialize_framebuffer_region(region_or_error.release_value()));
            });
        }));
        document->page().client().request_frame();
    }));

    return JsonValue {};
}

// 18.1 Print Page, https://w3c.github.io/webdriver/#dfn-print-page
Web::WebDriver::Response WebDriverConnection::print_page(JsonValue payload)
{
    dbgln("FIXME: WebDriverConnection::print_page({})", payload);
    return Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::UnsupportedOperation, "Print not implemented"sv);
}

// https://w3c.github.io/webdriver/#dfn-set-the-current-browsing-context
void WebDriverConnection::set_current_browsing_context(Web::HTML::Navigable const& navigable)
{
    // NB: The UI process holds the session's current browsing context and current parent browsing context, as the
    //     navigable may be hosted by another process.
    m_page_client->webdriver_did_set_current_browsing_context(*m_current_command_id, navigable.id());
}

// https://w3c.github.io/webdriver/#dfn-current-top-level-browsing-context
GC::Ptr<Web::HTML::BrowsingContext> WebDriverConnection::current_top_level_browsing_context()
{
    auto* traversable = as_if<Web::HTML::LocalNavigable>(*m_page_client->page().top_level_traversable());
    return traversable ? traversable->active_browsing_context() : nullptr;
}

Web::WebDriver::Response WebDriverConnection::ensure_top_level_browsing_context_is_open()
{
    TRY(ensure_current_top_level_browsing_context_is_open());
    return JsonValue {};
}

ErrorOr<void, Web::WebDriver::Error> WebDriverConnection::ensure_current_browsing_context_is_open()
{
    return Web::WebDriver::ensure_browsing_context_is_open(current_browsing_context());
}

ErrorOr<void, Web::WebDriver::Error> WebDriverConnection::ensure_current_top_level_browsing_context_is_open()
{
    return Web::WebDriver::ensure_browsing_context_is_open(current_top_level_browsing_context());
}

// https://w3c.github.io/webdriver/#dfn-handle-any-user-prompts
void WebDriverConnection::handle_any_user_prompts(GC::Ref<GC::Function<void()>> on_dialog_closed)
{
    Web::WebDriver::handle_any_user_prompts(m_page_client->page(),
        GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr(), on_dialog_closed), [](auto& connection, auto& on_dialog_closed, Optional<Web::WebDriver::Error> error) {
            if (!connection)
                return;
            if (error.has_value()) {
                connection->driver_execution_complete(error.release_value());
                return;
            }

            on_dialog_closed->function()();
        }));
}

// The step left of a command whose page was taken away by the navigation it started.
Web::WebDriver::Response WebDriverConnection::wait_for_navigation()
{
    wait_for_navigation_to_complete(GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr()), [](auto& connection, Web::WebDriver::Response response) {
        if (!connection)
            return;
        connection->driver_execution_complete(move(response));
    }));

    return JsonValue {};
}

// https://w3c.github.io/webdriver/#dfn-wait-for-navigation-to-complete
// FIXME: Update this AO to the latest spec steps.
void WebDriverConnection::wait_for_navigation_to_complete(OnNavigationComplete on_complete)
{
    // 1. If the current session has a page loading strategy of none, return success with data null.
    if (m_page_load_strategy == Web::WebDriver::PageLoadStrategy::None) {
        on_complete->function()(JsonValue {});
        return;
    }

    // 2. If the current browsing context is no longer open, return success with data null.
    if (Web::WebDriver::ensure_browsing_context_is_open(current_browsing_context()).is_error()) {
        on_complete->function()(JsonValue {});
        return;
    }

    auto navigable = current_browsing_context().active_document()->navigable();

    if (!navigable) {
        on_complete->function()(JsonValue {});
        return;
    }

    static constexpr auto reset_observers = [](auto& self) {
        if (self.m_navigation_observer) {
            self.m_navigation_observer->set_navigation_complete({});
            self.m_navigation_observer = nullptr;
        }
        if (self.m_document_observer) {
            self.m_document_observer->set_document_readiness_observer({});
            self.m_document_observer = nullptr;
        }
    };

    // 5. Let readiness target be the document readiness state associated with the current session’s page loading
    //    strategy, which can be found in the table of page load strategies.
    auto readiness_target = [this]() {
        switch (m_page_load_strategy) {
        case Web::WebDriver::PageLoadStrategy::Normal:
            return Web::HTML::DocumentReadyState::Complete;
        case Web::WebDriver::PageLoadStrategy::Eager:
            return Web::HTML::DocumentReadyState::Interactive;
        default:
            VERIFY_NOT_REACHED();
        };
    }();

    // 6. Wait for the current browsing context’s document readiness state to reach readiness target,
    //    or for the session page load timeout to pass, whichever occurs sooner.
    auto wait_for_document_readiness = GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr(), readiness_target), [](auto& connection, auto& readiness_target) {
        if (!connection)
            return;
        reset_observers(*connection);

        auto* document = connection->current_browsing_context().active_document();
        if (!document || document->readiness() == readiness_target) {
            connection->m_navigation_timer->stop_and_fire_timeout_handler();
            return;
        }

        connection->m_document_observer = Web::DOM::DocumentObserver::create(*document);
        connection->m_document_observer->set_document_readiness_observer(GC::create_function(GC::Heap::the(), GC::captures(connection, readiness_target), [](auto& connection, auto& readiness_target, Web::HTML::DocumentReadyState readiness) {
            if (!connection)
                return;
            if (readiness == readiness_target)
                connection->m_navigation_timer->stop_and_fire_timeout_handler();
        }));
    });

    // 3. Start a timer. If this algorithm has not completed before timer reaches the session’s session page load timeout
    //    in milliseconds, return an error with error code timeout.
    // NB: The waits below complete by firing this timer's handler early, so it is started before either is armed.
    m_navigation_timer = GC::Heap::the().allocate<GC::Timer>();

    m_navigation_timer->start(m_timeouts_configuration.page_load_timeout.value_or(300'000), GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr(), on_complete), [](auto& connection, auto& on_complete) {
        if (!connection)
            return;
        reset_observers(*connection);

        auto did_time_out = connection->m_navigation_timer->is_timed_out();
        connection->m_navigation_timer = nullptr;

        // 7. If the previous step completed by the session page load timeout being reached and the browser does
        //    not have an active user prompt, return error with error code timeout.
        if (did_time_out && !connection->current_browsing_context().active_document()->page().has_pending_dialog()) {
            on_complete->function()(Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::Timeout, "Navigation timed out"sv));
            return;
        }

        // 8. Return success with data null.
        on_complete->function()(JsonValue {});
    }));

    // 4. If there is an ongoing attempt to navigate the current browsing context that has not yet matured, wait for
    //    navigation to mature.
    // NB: A navigation matures when its document is activated, which is before that document is ready, so step 6
    //     stands on its own once there is nothing left to mature.
    if (navigable->ongoing_navigation().has<Empty>()) {
        wait_for_document_readiness->function()();
        return;
    }

    m_navigation_observer = Web::HTML::NavigationObserver::create(*navigable);
    m_navigation_observer->set_navigation_complete(wait_for_document_readiness);
}

void WebDriverConnection::page_did_open_dialog(Badge<PageClient>)
{
    // OPTMIZATION: If a dialog is opened while we are awaiting a specific document readiness state, that state will
    //              never be reached, as the dialog will block the HTML event loop from any further processing. Instead
    //              of waiting for the session's page load timeout to expire, unblock the waiter immediately. This also
    //              seems to match how other browsers behave.
    if (m_navigation_timer)
        m_navigation_timer->stop_and_fire_timeout_handler();

    Web::WebDriver::page_did_open_dialog(m_page_client->page());
}

// https://w3c.github.io/webdriver/#dfn-maximize-the-window
void WebDriverConnection::maximize_the_window()
{
    // To maximize the window, given an operating system level window with an associated top-level browsing context, run
    // the implementation-specific steps to transition the operating system level window into the maximized window state.
    // Return when the window has completed the transition, or within an implementation-defined timeout.
    current_top_level_browsing_context()->page().client().page_did_request_maximize_window(window_rect_completion());
}

Function<void()> WebDriverConnection::window_rect_completion()
{
    ++m_pending_window_rect_requests;
    return [connection = make_weak_ptr(), command_id = m_current_command_id] {
        if (!connection || command_id != connection->m_current_command_id)
            return;
        if (--connection->m_pending_window_rect_requests == 0)
            connection->driver_execution_complete(serialize_rect(compute_window_rect(connection->m_page_client->page())));
    };
}

// https://w3c.github.io/webdriver/#dfn-iconify-the-window
void WebDriverConnection::iconify_the_window(GC::Ref<GC::Function<void()>> on_complete)
{
    // To iconify the window, given an operating system level window with an associated top-level browsing context, run
    // implementation-specific steps to iconify, minimize, or hide the window from the visible screen.
    current_top_level_browsing_context()->page().client().page_did_request_minimize_window();

    // Do not return from this operation until the visibility state of the top-level browsing context’s active document
    // has reached the hidden state, or until the operation times out.
    wait_for_visibility_state(on_complete, Web::HTML::VisibilityState::Hidden);
}

// https://w3c.github.io/webdriver/#dfn-restore-the-window
void WebDriverConnection::restore_the_window(GC::Ref<GC::Function<void()>> on_complete)
{
    // To restore the window, given an operating system level window with an associated top-level browsing context, run
    // implementation-specific steps to restore or unhide the window to the visible screen.
    current_top_level_browsing_context()->page().client().page_did_request_restore_window();

    // Do not return from this operation until the visibility state of the top-level browsing context’s active document
    // has reached the visible state, or until the operation times out.
    wait_for_visibility_state(on_complete, Web::HTML::VisibilityState::Visible);
}

void WebDriverConnection::wait_for_visibility_state(GC::Ref<GC::Function<void()>> on_complete, Web::HTML::VisibilityState target_visibility_state)
{
    static constexpr auto VISIBILITY_STATE_TIMEOUT_MS = 5'000;

    auto* document = current_top_level_browsing_context()->active_document();

    if (document->visibility_state() == target_visibility_state) {
        on_complete->function()();
        return;
    }

    auto timer = GC::Heap::the().allocate<GC::Timer>();
    m_document_observer = Web::DOM::DocumentObserver::create(*document);

    m_document_observer->set_document_visibility_state_observer(GC::create_function(GC::Heap::the(), GC::captures(timer, target_visibility_state), [](auto& timer, auto& target_visibility_state, Web::HTML::VisibilityState visibility_state) {
        if (visibility_state == target_visibility_state)
            timer->stop_and_fire_timeout_handler();
    }));

    timer->start(VISIBILITY_STATE_TIMEOUT_MS, GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr(), on_complete), [](auto& connection, auto& on_complete) {
        if (!connection)
            return;
        connection->m_document_observer->set_document_visibility_state_observer(nullptr);
        connection->m_document_observer = nullptr;

        on_complete->function()();
    }));
}

// https://w3c.github.io/webdriver/#dfn-delete-cookies
void WebDriverConnection::delete_cookies(Optional<StringView> const& name)
{
    // For each cookie among all associated cookies of the current browsing context’s active document, un the substeps of the first matching condition:
    auto* document = current_browsing_context().active_document();

    for (auto& cookie : current_browsing_context().page().client().page_did_request_all_cookies_webdriver(document->url())) {
        // -> name is undefined
        // -> name is equal to cookie name
        if (!name.has_value() || name.value() == cookie.name) {
            // Set the cookie expiry time to a Unix timestamp in the past.
            cookie.expiry_time = UnixDateTime::earliest();
            current_browsing_context().page().client().page_did_update_cookie(cookie);
        }
        // -> Otherwise
        //    Do nothing.
    }
}

}
