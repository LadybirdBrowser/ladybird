/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Enumerate.h>
#include <AK/JsonObject.h>
#include <AK/MemoryStream.h>
#include <AK/NumericLimits.h>
#include <LibCore/EventLoop.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/Scripting/ScriptDebugger.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Page/Page.h>
#include <LibWebCommon/WebView/Debugger.h>
#include <WebContent/ConnectionFromClient.h>
#include <WebContent/DevToolsDebugger.h>
#include <WebContent/PageClient.h>
#include <WebContent/PageHost.h>

namespace WebContent {

DevToolsDebugger::DevToolsDebugger(ConnectionFromClient& client)
    : m_client(client)
{
    Web::HTML::set_script_debugger_pause_handler([weak_this = make_weak_ptr<DevToolsDebugger>()](Web::HTML::ScriptDebuggerPause const& pause) {
        if (!weak_this) {
            Web::HTML::continue_script_debugger(WebView::DebuggerResumeMode::Continue);
            return;
        }
        weak_this->handle_pause(pause);
    });
}

DevToolsDebugger::~DevToolsDebugger()
{
    if (Web::HTML::script_debugging_enabled() && !Web::HTML::script_debugger_is_paused())
        Web::HTML::disable_script_debugging();
}

void DevToolsDebugger::attach(PageClient& page)
{
    if (m_attached_page_ids.set(page.id()) != AK::HashSetResult::InsertedNewEntry)
        return;

    Web::HTML::enable_script_debugging();
    update_exception_pause_mode();
}

void DevToolsDebugger::configure(PageClient& page, WebView::DebuggerConfiguration configuration)
{
    m_configurations.set(page.id(), configuration);
    update_exception_pause_mode();
}

void DevToolsDebugger::detach(PageClient& page)
{
    m_attached_page_ids.remove(page.id());
    m_configurations.remove(page.id());
    update_exception_pause_mode();
    remove_breakpoints_for_page(page.id());
    m_blackboxed_sources.remove(page.id());
    if (m_paused_page_id == page.id()) {
        m_resume_mode = WebView::DebuggerResumeMode::Continue;
        m_resume_requested = true;
    }

    disable_if_unused();
}

void DevToolsDebugger::interrupt(PageClient& page)
{
    if (!m_attached_page_ids.contains(page.id()))
        return;

    Web::HTML::request_script_debugger_pause();
}

void DevToolsDebugger::update_blackboxing(PageClient& page, Utf16String url, Vector<WebView::DebuggerBlackboxRange> ranges, WebView::DebuggerBlackboxingOperation operation)
{
    auto page_sources = m_blackboxed_sources.find(page.id());
    Optional<size_t> source_index;
    if (page_sources != m_blackboxed_sources.end()) {
        for (auto const& [index, candidate] : enumerate(page_sources->value)) {
            if (candidate.url == url) {
                source_index = index;
                break;
            }
        }
    }

    if (!source_index.has_value()) {
        if (operation == WebView::DebuggerBlackboxingOperation::Unblackbox)
            return;
        auto& sources = m_blackboxed_sources.ensure(page.id());
        source_index = sources.size();
        sources.append({ move(url), {} });
        page_sources = m_blackboxed_sources.find(page.id());
    }

    auto& source = page_sources->value[*source_index];
    source.state.update(ranges, operation);
    if (source.state.is_empty())
        page_sources->value.remove(*source_index);

    if (page_sources->value.is_empty())
        m_blackboxed_sources.remove(page_sources);
}

ErrorOr<void> DevToolsDebugger::set_breakpoint(PageClient& page, WebView::DebuggerBreakpointLocation location, WebView::DebuggerBreakpointOptions options)
{
    if (auto registrations = m_breakpoints.find(page.id()); registrations != m_breakpoints.end()) {
        if (auto registration = registrations->value.find_if([&](auto const& registration) { return registration.location.represents_same_breakpoint_as(location); }); registration != registrations->value.end()) {
            registration->options = move(options);
            return {};
        }
    }

    auto column = location.column;
    if (column.has_value() && *column == NumericLimits<u32>::max())
        return Error::from_string_literal("Breakpoint column is too large");
    if (column.has_value())
        ++*column;

    Web::HTML::enable_script_debugging();
    ErrorOr<u32> id = [&]() -> ErrorOr<u32> {
        if (!location.source_id.has_value())
            return Web::HTML::add_script_debugger_breakpoint(location.filename, location.line, column);
        auto const* registry = page.devtools_script_registry(*location.source_id);
        if (!registry)
            return Error::from_string_literal("Unable to locate debugger source");
        return Web::HTML::add_script_debugger_breakpoint(*registry, location.source_id->script_id, location.line, column);
    }();
    if (id.is_error()) {
        disable_if_unused();
        return id.release_error();
    }
    m_breakpoints.ensure(page.id()).append({ move(location), move(options), id.release_value() });
    return {};
}

ErrorOr<void> DevToolsDebugger::remove_breakpoint(PageClient& page, WebView::DebuggerBreakpointLocation const& location)
{
    auto registrations = m_breakpoints.find(page.id());
    if (registrations == m_breakpoints.end())
        return Error::from_string_literal("Unable to locate debugger breakpoint");

    auto registration = registrations->value.find_if([&](auto const& candidate) {
        return candidate.location.represents_same_breakpoint_as(location);
    });
    if (registration == registrations->value.end())
        return Error::from_string_literal("Unable to locate debugger breakpoint");

    auto breakpoint_id = registration->id;
    registrations->value.remove(registration.index());
    if (registrations->value.is_empty())
        m_breakpoints.remove(registrations);

    bool breakpoint_is_still_used = false;
    for (auto const& page_breakpoints : m_breakpoints) {
        if (page_breakpoints.value.find_if([&](auto const& registration) { return registration.id == breakpoint_id; }) != page_breakpoints.value.end()) {
            breakpoint_is_still_used = true;
            break;
        }
    }

    if (!breakpoint_is_still_used)
        Web::HTML::remove_script_debugger_breakpoint(breakpoint_id);
    disable_if_unused();
    return {};
}

Vector<WebView::DebuggerEnvironment> DevToolsDebugger::environments_for_frame(PageClient& page, u64 frame_id)
{
    if (m_paused_page_id != page.id())
        return {};

    auto frame = m_paused_frames.get(frame_id);
    if (!frame.has_value())
        return {};

    return Web::HTML::script_debugger_frame_environments(*frame, m_next_environment_id);
}

ErrorOr<WebView::DebuggerEvaluationResult> DevToolsDebugger::evaluate_in_frame(PageClient& page, u64 frame_id, Utf16View source_text)
{
    if (m_paused_page_id != page.id())
        return Error::from_string_literal("Debugger is not paused for this page");

    auto frame = m_paused_frames.get(frame_id);
    if (!frame.has_value())
        return Error::from_string_literal("Unable to locate paused frame");

    return Web::HTML::evaluate_in_script_debugger_frame(*frame, source_text);
}

ErrorOr<WebView::DebuggerObjectProperties> DevToolsDebugger::properties_for_object(PageClient& page, u64 object_id)
{
    if (m_paused_page_id != page.id())
        return Error::from_string_literal("Debugger is not paused for this page");
    return Web::HTML::script_debugger_object_properties(object_id);
}

void DevToolsDebugger::resume(PageClient& page, WebView::DebuggerResumeMode mode)
{
    if (m_paused_page_id != page.id())
        return;

    m_resume_mode = mode;
    m_resume_requested = true;
}

PageClient* DevToolsDebugger::paused_page_client(Web::HTML::ScriptDebuggerPause const& pause) const
{
    auto window = pause.window;
    if (!window)
        return nullptr;

    for (auto page_id : m_attached_page_ids) {
        auto page = m_client.page_host().page(page_id);
        if (page.has_value() && &page->page() == &window->page())
            return &*page;
    }
    return nullptr;
}

static Optional<WebView::StackFrame> console_stack_frame(PageClient& page, Web::HTML::ScriptDebuggerPause const& pause, size_t frame_index)
{
    auto const& stack_frame = pause.frames[frame_index];
    if (!stack_frame.has_source_code)
        return {};

    auto source = page.devtools_source_description_of_paused_frame(frame_index);
    if (!source.has_value())
        return {};

    auto line = source->source_start_line;
    auto column = source->source_start_column + 1;
    if (stack_frame.position.has_value()) {
        line = stack_frame.position->line;
        column = stack_frame.position->column;
    }

    return WebView::StackFrame {
        .function = stack_frame.function_name.to_utf8(),
        .file = source->display_url.to_utf8(),
        .line = line,
        .column = column,
    };
}

void DevToolsDebugger::emit_logpoint(PageClient& page, Web::HTML::ScriptDebuggerPause const& pause, WebView::DebuggerBreakpointOptions const& options)
{
    VERIFY(options.log_value.has_value());
    auto result = Web::HTML::evaluate_script_debugger_logpoint(0, *options.log_value);

    WebView::ConsoleLogType type = WebView::ConsoleLogType::LogPoint;
    Vector<JsonValue> arguments;
    result.visit(
        [&](Vector<JsonValue>& values) { arguments = move(values); },
        [&](String& message) {
            type = WebView::ConsoleLogType::LogPointError;
            arguments.append(move(message));
        });

    Optional<Vector<WebView::StackFrame>> stacktrace;
    if (options.show_stacktrace) {
        stacktrace = Vector<WebView::StackFrame> {};
        for (size_t frame_index = 0; frame_index < pause.frames.size(); ++frame_index) {
            if (auto frame = console_stack_frame(page, pause, frame_index); frame.has_value())
                stacktrace->append(frame.release_value());
        }
    }

    page.did_output_js_console_message({
        .timestamp = UnixDateTime::now(),
        .output = WebView::ConsoleLog {
            .level = type == WebView::ConsoleLogType::LogPoint ? WebView::ConsoleLogLevel::Log : WebView::ConsoleLogLevel::Error,
            .arguments = move(arguments),
            .type = type,
            .location = console_stack_frame(page, pause, 0),
            .stacktrace = move(stacktrace),
        },
    });
}

static Utf16String debugger_source_url(Web::HTML::ScriptRegistry::Description const& source)
{
    if (source.url.has_value())
        return Utf16String::from_utf8(source.url->serialize());
    return source.display_url;
}

static bool debugger_position_is_before(WebView::DebuggerSourcePosition const& left, WebView::DebuggerSourcePosition const& right)
{
    return left.line < right.line || (left.line == right.line && left.column < right.column);
}

bool DevToolsDebugger::pause_is_blackboxed(PageClient& page, Web::HTML::ScriptDebuggerPause const& pause) const
{
    auto page_sources = m_blackboxed_sources.find(page.id());
    if (page_sources == m_blackboxed_sources.end() || pause.frames.is_empty())
        return false;

    auto const& stack_frame = pause.frames.first();
    if (!stack_frame.has_source_code)
        return false;

    auto source = page.devtools_source_description_of_paused_frame(0);
    if (!source.has_value())
        return false;

    auto source_url = debugger_source_url(*source);
    auto blackboxed_source = page_sources->value.find_if([&](auto const& candidate) {
        return candidate.url == source_url;
    });
    if (blackboxed_source == page_sources->value.end())
        return false;
    WebView::DebuggerSourcePosition position {
        .line = source->source_start_line,
        .column = source->source_start_column,
    };
    if (stack_frame.position.has_value()) {
        position.line = stack_frame.position->line;
        position.column = stack_frame.position->column > 0
            ? stack_frame.position->column - 1
            : 0;
    }

    auto position_is_in_ranges = [&](auto const& ranges) {
        return ranges.find_if([&](auto const& range) {
            return !debugger_position_is_before(position, range.start)
                && !debugger_position_is_before(range.end, position);
        }) != ranges.end();
    };

    if (blackboxed_source->state.fully_blackboxed)
        return !position_is_in_ranges(blackboxed_source->state.unblackboxed_ranges);

    return position_is_in_ranges(blackboxed_source->state.blackboxed_ranges);
}

void DevToolsDebugger::handle_pause(Web::HTML::ScriptDebuggerPause const& pause)
{
    using Web::HTML::ScriptDebuggerPauseReason;

    auto* page = paused_page_client(pause);
    if (!page) {
        Web::HTML::continue_script_debugger(WebView::DebuggerResumeMode::Continue);
        return;
    }

    auto configuration = m_configurations.get(page->id()).value_or(WebView::DebuggerConfiguration {});
    auto continue_after_filtered_pause = [&] {
        if (pause.reason == ScriptDebuggerPauseReason::Breakpoint)
            Web::HTML::continue_script_debugger_preserving_step_state();
        else
            Web::HTML::continue_script_debugger(WebView::DebuggerResumeMode::Continue);
    };
    auto blackboxing_applies = pause.reason == ScriptDebuggerPauseReason::DebuggerStatement
        || pause.reason == ScriptDebuggerPauseReason::Exception
        || pause.reason == ScriptDebuggerPauseReason::Step;
    if (blackboxing_applies && pause_is_blackboxed(*page, pause)) {
        Web::HTML::continue_script_debugger_preserving_step_state();
        return;
    }

    auto should_filter_pause = [&] {
        switch (pause.reason) {
        case ScriptDebuggerPauseReason::Breakpoint:
            return configuration.skip_breakpoints;
        case ScriptDebuggerPauseReason::DebuggerStatement:
            return !configuration.should_pause_on_debugger_statement;
        case ScriptDebuggerPauseReason::Exception:
            return configuration.skip_breakpoints || !configuration.pause_on_exceptions
                || (configuration.ignore_caught_exceptions && pause.exception_will_be_caught);
        case ScriptDebuggerPauseReason::Entry:
        case ScriptDebuggerPauseReason::Step:
            return false;
        }
        VERIFY_NOT_REACHED();
    }();
    if (should_filter_pause) {
        continue_after_filtered_pause();
        return;
    }

    Optional<Utf16String> condition_error;
    if (pause.reason == ScriptDebuggerPauseReason::Breakpoint) {
        bool should_pause = false;
        auto registrations = m_breakpoints.find(page->id());
        if (registrations != m_breakpoints.end()) {
            for (auto const& registration : registrations->value) {
                if (!pause.breakpoint_ids.contains_slow(registration.id))
                    continue;
                VERIFY(!pause.frames.is_empty());
                Optional<Utf16String> registration_condition_error;
                if (registration.options.condition.has_value() && !registration.options.condition->is_empty()) {
                    auto result = Web::HTML::evaluate_script_debugger_condition(0, *registration.options.condition);
                    if (auto* error = result.get_pointer<Utf16String>())
                        registration_condition_error = move(*error);
                    else if (!result.get<bool>())
                        continue;
                }

                if (registration.options.log_value.has_value() && !registration.options.log_value->is_empty()) {
                    emit_logpoint(*page, pause, registration.options);
                    continue;
                }

                should_pause = true;
                if (registration_condition_error.has_value())
                    condition_error = registration_condition_error.release_value();
            }
        }
        if (!should_pause) {
            continue_after_filtered_pause();
            return;
        }
    }

    m_paused_frames.clear();

    WebView::DebuggerPause debugger_pause {
        .reason = [&] {
            if (condition_error.has_value())
                return WebView::DebuggerPauseReason::BreakpointConditionThrown;
            switch (pause.reason) {
            case ScriptDebuggerPauseReason::Breakpoint:
                return WebView::DebuggerPauseReason::Breakpoint;
            case ScriptDebuggerPauseReason::DebuggerStatement:
                return WebView::DebuggerPauseReason::DebuggerStatement;
            case ScriptDebuggerPauseReason::Entry:
                return WebView::DebuggerPauseReason::Entry;
            case ScriptDebuggerPauseReason::Exception:
                return WebView::DebuggerPauseReason::Exception;
            case ScriptDebuggerPauseReason::Step:
                return WebView::DebuggerPauseReason::ResumeLimit;
            }
            VERIFY_NOT_REACHED();
        }(),
        .reason_message = move(condition_error),
        .exception = pause.has_exception ? Optional<WebView::DebuggerValue> { Web::HTML::script_debugger_exception() } : OptionalNone {},
        .frames = {},
    };

    for (auto const& [frame_index, stack_frame] : enumerate(pause.frames)) {
        if (!stack_frame.has_source_code)
            continue;

        auto source = page->devtools_source_description_of_paused_frame(frame_index);
        if (!source.has_value())
            continue;

        auto line = source->source_start_line;
        auto column = source->source_start_column;
        if (stack_frame.position.has_value()) {
            line = stack_frame.position->line;
            column = stack_frame.position->column > 0 ? stack_frame.position->column - 1 : 0;
        }

        auto frame_id = m_next_frame_id++;
        m_paused_frames.set(frame_id, frame_index);
        debugger_pause.frames.append(WebView::DebuggerFrame {
            .id = frame_id,
            .display_name = stack_frame.function_name,
            .location = {
                .source = source.release_value(),
                .line = line,
                .column = column,
            },
            .this_value = Web::HTML::script_debugger_frame_this_value(frame_index),
            .arguments = Web::HTML::script_debugger_frame_arguments(frame_index),
        });
    }

    if (debugger_pause.frames.is_empty()) {
        m_paused_frames.clear();
        Web::HTML::continue_script_debugger(WebView::DebuggerResumeMode::Continue);
        return;
    }

    m_paused_page_id = page->id();
    m_resume_mode = WebView::DebuggerResumeMode::Continue;
    m_resume_requested = false;
    m_is_handling_pause = true;
    auto paused_page_id = page->id();

    auto event_loop_pause = Web::HTML::main_thread_event_loop().pause();
    m_client.async_did_pause_debugger(page->id(), move(debugger_pause));
    Core::EventLoop::current().spin_until([this] {
        return m_resume_requested;
    });

    m_client.async_did_resume_debugger(paused_page_id);

    m_is_handling_pause = false;
    m_paused_page_id = {};
    m_paused_frames.clear();
    Web::HTML::continue_script_debugger(m_resume_mode);
    schedule_disable_if_unused();
}

void DevToolsDebugger::update_exception_pause_mode()
{
    using Web::HTML::ScriptDebuggerPauseOnExceptions;

    auto mode = ScriptDebuggerPauseOnExceptions::None;
    for (auto const& configuration : m_configurations) {
        if (!configuration.value.pause_on_exceptions)
            continue;
        mode = configuration.value.ignore_caught_exceptions
            ? ScriptDebuggerPauseOnExceptions::Uncaught
            : ScriptDebuggerPauseOnExceptions::All;
        if (mode == ScriptDebuggerPauseOnExceptions::All)
            break;
    }
    Web::HTML::set_script_debugger_pause_on_exceptions(mode);
}

void DevToolsDebugger::disable_if_unused()
{
    if (!m_attached_page_ids.is_empty() || !m_breakpoints.is_empty() || m_is_handling_pause)
        return;

    if (Web::HTML::script_debugging_enabled())
        Web::HTML::disable_script_debugging();
}

void DevToolsDebugger::schedule_disable_if_unused()
{
    Core::deferred_invoke([weak_this = make_weak_ptr<DevToolsDebugger>()] {
        if (weak_this)
            weak_this->disable_if_unused();
    });
}

void DevToolsDebugger::remove_breakpoints_for_page(Web::PageId page_id)
{
    auto registrations = m_breakpoints.take(page_id);
    if (!registrations.has_value())
        return;

    for (auto const& registration : *registrations) {
        bool breakpoint_is_still_used = false;
        for (auto const& page_breakpoints : m_breakpoints) {
            if (page_breakpoints.value.find_if([&](auto const& candidate) { return candidate.id == registration.id; }) != page_breakpoints.value.end()) {
                breakpoint_is_still_used = true;
                break;
            }
        }
        if (!breakpoint_is_still_used)
            Web::HTML::remove_script_debugger_breakpoint(registration.id);
    }
}

}
