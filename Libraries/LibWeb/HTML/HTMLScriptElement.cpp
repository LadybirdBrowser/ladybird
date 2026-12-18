/*
 * Copyright (c) 2018-2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, networkException <networkexception@serenityos.org>
 * Copyright (c) 2026, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Function.h>
#include <LibGC/Heap.h>
#include <LibWeb/ContentSecurityPolicy/BlockingAlgorithms.h>
#include <LibWeb/ContentSecurityPolicy/Directives/HTMLIntegration.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/HTML/CORSSettingAttribute.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLScriptElement.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/Fetching.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/SVG/SVGElement.h>
#include <LibWeb/TrustedTypes/RequireTrustedTypesForDirective.h>
#include <LibWeb/TrustedTypes/TrustedTypePolicy.h>

// NB: What the steps of the script elements, HTML and SVG, which libweb_rust runs, ask of C++, see
//     Rust/src/html/script.rs.

namespace Web::DOM {

extern "C" {
// Defined in Libraries/LibWeb/Bindings/Rust/src/bindings/realm_data.rs.
bool web_bindings_running_script_is_of_other_world();
// Defined in Libraries/LibWeb/Bindings/Rust/src/html/import_map.rs.
void* web_html_create_an_import_map_parse_result(HTML::EnvironmentSettingsObject&, FlatPtr input, URL::FFI::RustUrl const& base_url);
void web_html_register_an_import_map(HTML::EnvironmentSettingsObject&, void* result);
}

bool RustFFI::web_html_script_element_get_trusted_type_compliant_text(Node* element, size_t script_text, bool sink_is_html, size_t* compliant_string)
{
    auto result = TrustedTypes::get_trusted_type_compliant_script_text(
        HTML::relevant_settings_object(element->document()),
        Utf16String::from_raw(script_text),
        sink_is_html ? TrustedTypes::InjectionSink::HTMLScriptElement_text : TrustedTypes::InjectionSink::SVGScriptElement_text);
    if (result.is_exception()) {
        WebIDL::discard_exception(result.exception());
        return false;
    }
    *compliant_string = result.release_value().into_raw();
    return true;
}

bool RustFFI::web_html_script_element_running_script_is_of_other_world()
{
    return web_bindings_running_script_is_of_other_world();
}

bool RustFFI::web_html_script_element_inline_behavior_is_blocked_by_csp(Node* element, size_t source_text)
{
    using ContentSecurityPolicy::Directives::Directive;
    auto source = Utf16String::from_raw(source_text);
    return ContentSecurityPolicy::should_elements_inline_type_behavior_be_blocked_by_content_security_policy(as<Element>(*element), Directive::InlineType::Script, source.utf16_view()) == Directive::Result::Blocked;
}

void RustFFI::web_html_script_element_queue_error_event_task(Node* node)
{
    auto& element = as<Element>(*node);
    element.queue_an_element_task(HTML::Task::Source::DOMManipulation, GC::create_function(GC::Heap::the(), GC::captures(element), [](Element& element) {
        element.dispatch_event(Event::create(HTML::EventNames::error, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(element))));
    }));
}

size_t RustFFI::web_html_script_element_cryptographic_nonce_if_nonceable(Node* node)
{
    using namespace ContentSecurityPolicy::Directives;
    auto& element = as<Element>(*node);
    if (is_element_nonceable(element) != Nonceable::Yes)
        return Utf16String {}.into_raw();
    if (auto const* html_element = as_if<HTML::HTMLElement>(element))
        return Utf16String { html_element->nonce() }.into_raw();
    return Utf16String { as<SVG::SVGElement>(element).nonce() }.into_raw();
}

// A URL that the steps in Rust hold between parsing it and fetching it.
struct ParsedScriptURL {
    AK_ALLOC_WITH_KMALLOC;

public:
    URL::URL url;
};

void* RustFFI::web_html_script_element_encoding_parse_url(Node* element, size_t url)
{
    auto parsed_url = element->document().encoding_parse_url(Utf16String::from_raw(url));
    if (!parsed_url.has_value())
        return nullptr;
    return new ParsedScriptURL { parsed_url.release_value() };
}

static HTML::ScriptFetchOptions script_fetch_options_from_ffi(RustFFI::FfiScriptFetchOptions const& options)
{
    using Fetch::Infrastructure::Request;
    return {
        .cryptographic_nonce = Utf16String::from_raw(options.cryptographic_nonce),
        .integrity_metadata = Utf16String::from_raw(options.integrity_metadata),
        .parser_metadata = options.is_parser_inserted ? Request::ParserMetadata::ParserInserted : Request::ParserMetadata::NotParserInserted,
        .credentials_mode = HTML::cors_settings_attribute_credentials_mode(static_cast<HTML::CORSSettingAttribute>(options.cors_setting)),
        .referrer_policy = ReferrerPolicy::from_string(Utf16String::from_raw(options.referrer_policy)).value_or(ReferrerPolicy::ReferrerPolicy::EmptyString),
        .render_blocking = options.is_render_blocking,
        .fetch_priority = Fetch::Infrastructure::request_priority_from_string(Utf16String::from_raw(options.fetch_priority)).value_or(Request::Priority::Auto),
    };
}

void RustFFI::web_html_script_element_fetch_a_classic_script(Node* node, void* raw_url, FfiScriptFetchOptions const* options, u8 cors_setting, size_t encoding)
{
    auto& element = as<Element>(*node);
    auto parsed_url = adopt_own(*static_cast<ParsedScriptURL*>(raw_url));
    auto on_complete = HTML::create_on_fetch_script_complete(GC::Heap::the(), GC::captures(element), [](Element& element, GC::Ptr<HTML::Script> result) {
        rust_html_mark_script_element_as_ready(&element, result.ptr());
    });
    HTML::fetch_classic_script(parsed_url->url, element.document().relevant_settings_object(), script_fetch_options_from_ffi(*options), static_cast<HTML::CORSSettingAttribute>(cors_setting), Utf16String::from_raw(encoding), on_complete);
}

static HTML::OnFetchScriptComplete queue_a_task_to_mark_as_ready_on_complete(Element& element)
{
    return HTML::create_on_fetch_script_complete(GC::Heap::the(), GC::captures(element), [](Element& element, GC::Ptr<HTML::Script> result) {
        element.queue_an_element_task(HTML::Task::Source::Networking, GC::create_function(GC::Heap::the(), GC::captures(element, result), [](Element& element, GC::Ptr<HTML::Script>& result) {
            RustFFI::rust_html_mark_script_element_as_ready(&element, result.ptr());
        }));
    });
}

void RustFFI::web_html_script_element_fetch_an_external_module_script_graph(Node* node, void* raw_url, FfiScriptFetchOptions const* ffi_options, bool resolve_integrity_metadata)
{
    auto& element = as<Element>(*node);
    auto parsed_url = adopt_own(*static_cast<ParsedScriptURL*>(raw_url));
    auto& settings_object = element.document().relevant_settings_object();
    auto options = script_fetch_options_from_ffi(*ffi_options);
    if (resolve_integrity_metadata)
        options.integrity_metadata = HTML::resolve_a_module_integrity_metadata(parsed_url->url, settings_object);

    // AD-HOC: Queue an element task on the networking task source to run the onComplete steps
    // This resolves an edge case where the element can be marked as ready before its steps to run when the result is
    // ready are set.
    // See https://github.com/whatwg/html/issues/12073
    HTML::fetch_external_module_script_graph(parsed_url->url, settings_object, options, queue_a_task_to_mark_as_ready_on_complete(element));
}

void RustFFI::web_html_script_element_fetch_an_inline_module_script_graph(Node* node, size_t source_text, size_t source_line_number, bool from_document_source, FfiScriptFetchOptions const* options)
{
    auto& element = as<Element>(*node);
    auto& document = element.document();

    // NB: The steps that run given the result queue an element task on the networking task source, as step 34 says.
    HTML::fetch_inline_module_script_graph(document.url().to_byte_string(), Utf16String::from_raw(source_text), document.base_url(), document.relevant_settings_object(), script_fetch_options_from_ffi(*options), source_line_number, from_document_source, queue_a_task_to_mark_as_ready_on_complete(element));
}

void* RustFFI::web_html_script_element_create_a_classic_script(Node* element, size_t source_text, size_t source_line_number, bool from_document_source, FfiScriptFetchOptions const* options)
{
    auto& document = element->document();
    auto script = HTML::ClassicScript::create(document.url().to_byte_string(), Utf16String::from_raw(source_text), document.relevant_settings_object(), document.base_url(), source_line_number, HTML::ClassicScript::MutedErrors::No, from_document_source ? HTML::ScriptRegistry::IsInlineSource::Yes : HTML::ScriptRegistry::IsInlineSource::No);
    script->set_fetch_options(script_fetch_options_from_ffi(*options));
    return static_cast<HTML::Script*>(script.ptr());
}

void* RustFFI::web_html_script_element_create_an_import_map_parse_result(Node* element, size_t source_text)
{
    return web_html_create_an_import_map_parse_result(HTML::relevant_settings_object(*element), source_text, element->document().base_url().to_rust());
}

void RustFFI::web_html_script_element_run_the_classic_script(void* script)
{
    (void)as<HTML::ClassicScript>(*static_cast<HTML::Script*>(script)).run();
}

void RustFFI::web_html_script_element_run_the_module_script(void* script)
{
    as<HTML::ModuleScript>(*static_cast<HTML::Script*>(script)).run();
}

void RustFFI::web_html_script_element_register_an_import_map(Node* element, void* result)
{
    web_html_register_an_import_map(HTML::relevant_settings_object(*element), result);
}

}
