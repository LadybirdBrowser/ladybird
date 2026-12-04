/*
 * Copyright (c) 2022, David Tuin <davidot@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/TypeCasts.h>
#include <LibJS/Console.h>
#include <LibJS/Debugger.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/ConsoleObject.h>
#include <LibJS/Runtime/VM.h>
#include <LibJS/Runtime/Value.h>
#include <LibWeb/HTML/DedicatedWorkerGlobalScope.h>
#include <LibWeb/HTML/ErrorEvent.h>
#include <LibWeb/HTML/ErrorInformation.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/ExceptionReporter.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/WebDriver/BiDi/BiDi.h>
#include <LibWeb/WebIDL/DOMException.h>

namespace Web::HTML {

// Called by the Rust bindings, in Libraries/LibWeb/Bindings/Rust/src/html/promise_rejection_tracking.rs.
extern "C" {
void web_html_report_unhandled_rejection_to_console(JS::Realm& realm, JSValue reason);
}

void web_html_report_unhandled_rejection_to_console(JS::Realm& realm, JSValue reason)
{
    report_exception_to_console(JS::HostABI::value_from_abi(reason), realm, ErrorInPromise::Yes);
}

void report_exception_to_console(JS::Value value, JS::Realm& realm, ErrorInPromise error_in_promise)
{
    // NB: Whatever comes out of an aborted script is no error of its own.
    if (realm.vm().interrupt_requested())
        return;

    auto& console = realm.intrinsics().console_object()->console();

    if (value.is_object()) {
        auto& object = value.as_object();
        auto& vm = object.vm();
        auto name = object.get_without_side_effects(vm.names.name);
        auto message = object.get_without_side_effects(vm.names.message);
        if (name.is_accessor() || message.is_accessor()) {
            // The result is not going to be useful, let's just print the value. This affects DOMExceptions, for example.
            if (auto exception = Bindings::dom_exception_report_details(object); exception.has_value()) {
                dbgln("\033[31;1mUnhandled JavaScript exception{}:\033[0m {}", error_in_promise == ErrorInPromise::Yes ? " (in promise)" : "", JS::Console::escape_for_terminal(ByteString::formatted("{}: {}", exception->name, exception->message)));
            } else {
                dbgln("\033[31;1mUnhandled JavaScript exception{}:\033[0m {}", error_in_promise == ErrorInPromise::Yes ? " (in promise)" : "", JS::Console::escape_for_terminal(ByteString::formatted("{}", JS::Value(&object))));
            }
        } else {
            dbgln("\033[31;1mUnhandled JavaScript exception{}:\033[0m {}", error_in_promise == ErrorInPromise::Yes ? " (in promise)" : "", JS::Console::escape_for_terminal(ByteString::formatted("[{}] {}", name, message)));
        }
        if (auto const* error_data = object.error_data()) {
            Utf16String exception_name;
            Utf16String exception_message;
            if (auto exception = Bindings::dom_exception_report_details(object); exception.has_value()) {
                exception_name = Utf16String::from_utf8(exception->name.bytes());
                exception_message = Utf16String::from_utf8(exception->message.bytes());
            } else {
                exception_name = name.to_utf16_string_without_side_effects();
                exception_message = message.to_utf16_string_without_side_effects();
            }
            auto stack = error_data->stack_string(JS::CompactTraceback::Yes);
            dbgln("{}", JS::Console::escape_for_terminal(stack.utf16_view()));
            console.report_exception(exception_name, exception_message, *error_data, error_in_promise == ErrorInPromise::Yes);
            return;
        }
    } else {
        dbgln("\033[31;1mUnhandled JavaScript exception{}:\033[0m {}", error_in_promise == ErrorInPromise::Yes ? " (in promise)" : "", JS::Console::escape_for_terminal(ByteString::formatted("{}", value)));
    }

    auto utf16_message = value.to_utf16_string_without_side_effects();
    auto error = JS::Error::create(realm, utf16_message);
    console.report_exception("Error"_utf16, utf16_message, *error, error_in_promise == ErrorInPromise::Yes);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#report-an-exception
void report_an_exception(JS::Object& global, JS::Value exception, OmitError omit_error, GC::Ptr<Script> script)
{
    report_an_exception(global, exception, {}, omit_error, script);
}

void report_an_exception(JS::Object& global, JS::Value exception, Optional<ErrorInformation> precomputed_error_info, OmitError omit_error, GC::Ptr<Script> script)
{
    auto& realm = relevant_realm(global);
    auto& vm = realm.vm();

    // NB: Whatever comes out of an aborted script is no error of its own.
    if (vm.interrupt_requested())
        return;

    // 1. Let notHandled be true.
    bool not_handled = true;

    // 2. Let errorInfo be the result of extracting error information from exception.
    // NB: An exception from a dedicated worker stays in the worker, so its Worker object's relevant global object
    //     reports it with the information the worker sent along with it.
    bool has_precomputed_error_info = precomputed_error_info.has_value();
    auto error_info = has_precomputed_error_info ? precomputed_error_info.release_value() : extract_error_information(vm, exception);

    // 3. Let script be a script found in an implementation-defined way, or null. This should usually be the
    //    running script (most notably during run a classic script).
    // NB: The running script's execution context is gone by the time its error gets reported, so callers that know
    //     the script pass it in.
    if (!script) {
        vm.get_active_script_or_module().visit(
            [&](GC::Ref<JS::Script> const& js_script) {
                script = script_from_host_defined(js_script->host_defined());
            },
            [&](GC::Ref<JS::Module> const& module) {
                script = script_from_host_defined(module->host_defined());
            },
            [](auto const&) { });
    }

    // NB: A parse error is created before its script runs, so take its location from the script.
    if (script && !script->parse_error().is_null() && script->parse_error() == exception) {
        error_info.filename = Utf16String::from_utf8(script->filename());
        if (auto const& position = script->parse_error_position(); position.has_value()) {
            error_info.lineno = position->line;
            error_info.colno = position->column;
        }
    }

    // 4. If script is a classic script and script's muted errors is true, then set errorInfo[error] to null,
    //    errorInfo[message] to "Script error.", errorInfo[filename] to the empty string, errorInfo[lineno] to
    //    0, and errorInfo[colno] to 0.
    if (auto* classic_script = as_if<ClassicScript>(script.ptr()); classic_script && classic_script->muted_errors() == ClassicScript::MutedErrors::Yes) {
        error_info.error = JS::js_null();
        error_info.message = "Script error."_utf16;
        error_info.filename = Utf16String {};
        error_info.lineno = 0;
        error_info.colno = 0;
    }

    // 5. If omitError is true, then set errorInfo[error] to null.
    if (omit_error == OmitError::Yes)
        error_info.error = JS::js_null();

    // 6. If global is not in error reporting mode, then:
    // NB: WorkletGlobalScope's IDL interface does not inherit from EventTarget, so nothing can observe its in error
    //     reporting mode and only Window and WorkerGlobalScope keep one.
    auto* window_or_worker = window_or_worker_global_scope_from_global_object(global);
    if (window_or_worker && !window_or_worker->is_in_error_reporting_mode()) {
        // 1. Set global's in error reporting mode to true.
        window_or_worker->set_in_error_reporting_mode(true);

        // 2. If global implements EventTarget, then set notHandled to the result of firing an event named
        //    error at global, using ErrorEvent, with the cancelable attribute initialized to true, and
        //    additional attributes initialized according to errorInfo.
        not_handled = window_or_worker->this_impl().dispatch_event(create_error_event(realm, EventNames::error, { .cancelable = true }, error_info));

        // 3. Set global's in error reporting mode to false.
        window_or_worker->set_in_error_reporting_mode(false);
    }

    // 7. If notHandled is true, then:
    if (not_handled) {
        // https://w3c.github.io/webdriver-bidi/#event-log-entryAdded
        // NB: WebDriver BiDi defines error reporting steps for an error that is not handled.
        if (WebDriver::BiDi::is_active())
            WebDriver::BiDi::error_reporting_steps(principal_realm_settings_object(realm), exception);

        // 1. Set errorInfo[error] to null.
        error_info.error = JS::js_null();

        // 2. If global implements DedicatedWorkerGlobalScope, queue a global task on the DOM manipulation
        //    task source with the global's associated Worker's relevant global object to run these steps:
        if (auto* dedicated_worker_global_scope = Bindings::impl_from<DedicatedWorkerGlobalScope>(&global)) {
            if (auto* page = dedicated_worker_global_scope->page()) {
                page->client().page_did_report_worker_exception(
                    error_info.message,
                    error_info.filename,
                    error_info.lineno,
                    error_info.colno);
            }
        }
        // 3. Otherwise, the user agent may report exception to a developer console.
        else if (has_precomputed_error_info) {
            dbgln("\033[31;1mUnhandled JavaScript exception:\033[0m {}", JS::Console::escape_for_terminal(error_info.message.utf16_view()));
            dbgln("    at {}:{}:{}", JS::Console::escape_for_terminal(error_info.filename.utf16_view()), error_info.lineno, error_info.colno);
            realm.intrinsics().console_object()->console().report_exception("Error"_utf16, error_info.message, error_info.filename, error_info.lineno, error_info.colno, false);
        } else {
            report_exception_to_console(exception, realm, ErrorInPromise::No);
        }
    }
}

// https://html.spec.whatwg.org/multipage/webappapis.html#report-the-exception
void report_exception(JS::Completion const& throw_completion, JS::Realm& realm)
{
    VERIFY(throw_completion.type() == JS::Completion::Type::Throw);
    report_exception_to_console(throw_completion.value(), realm, ErrorInPromise::No);
    if (auto* debugger = realm.vm().debugger())
        debugger->did_finish_exception_propagation(throw_completion.value());
}

}
