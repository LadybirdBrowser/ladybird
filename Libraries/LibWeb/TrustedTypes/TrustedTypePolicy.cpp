/*
 * Copyright (c) 2025, Miguel Sacristán Izcue <miguel_tete17@hotmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/TrustedTypes/TrustedTypePolicy.h>

#include <LibGC/Ptr.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/TrustedTypes/RequireTrustedTypesForDirective.h>
#include <LibWeb/TrustedTypes/TrustedHTML.h>
#include <LibWeb/TrustedTypes/TrustedScript.h>
#include <LibWeb/TrustedTypes/TrustedScriptURL.h>
#include <LibWeb/WebIDL/ExceptionOr.h>

namespace Web::TrustedTypes {

extern "C" {
// Defined in Bindings/Rust/src/trusted_types/trusted_type_policy.rs.
u8 web_rust_trusted_types_get_trusted_type_compliant_string(u8 expected_type, HTML::EnvironmentSettingsObject& global_settings_object, u8 input_kind, void* input_cell, FlatPtr input_string, FlatPtr sink, FlatPtr sink_group, FlatPtr* string);
u8 web_rust_trusted_types_get_trusted_type_compliant_script_text(HTML::EnvironmentSettingsObject& global_settings_object, FlatPtr script_text, FlatPtr sink, FlatPtr* string);
u8 web_rust_trusted_types_get_trusted_types_compliant_attribute_value(FlatPtr attribute_name, FlatPtr attribute_ns, FlatPtr element_local_name, FlatPtr element_namespace, HTML::EnvironmentSettingsObject& global_settings_object, u8 input_kind, void* input_cell, FlatPtr input_string, FlatPtr* string);
bool web_rust_trusted_types_process_value_with_a_default_policy(u8 trusted_type_name, HTML::EnvironmentSettingsObject& global_settings_object, u8 input_kind, void* input_cell, FlatPtr input_string, FlatPtr sink, void** result);
}

// The kind is 0 for a string, or the TrustedTypeName plus one.
struct InputABI {
    u8 kind { 0 };
    void* cell { nullptr };
    FlatPtr string { 0 };
};

static InputABI input_to_abi(Variant<GC::Ref<TrustedHTML>, GC::Ref<TrustedScript>, GC::Ref<TrustedScriptURL>, Utf16String> const& input)
{
    return input.visit(
        [](GC::Ref<TrustedHTML> const& value) { return InputABI { 1, value.ptr(), 0 }; },
        [](GC::Ref<TrustedScript> const& value) { return InputABI { 2, value.ptr(), 0 }; },
        [](GC::Ref<TrustedScriptURL> const& value) { return InputABI { 3, value.ptr(), 0 }; },
        [](Utf16String const& value) { return InputABI { 0, nullptr, Utf16String { value }.into_raw() }; });
}

static Utf16String stringified(Variant<GC::Ref<TrustedHTML>, GC::Ref<TrustedScript>, GC::Ref<TrustedScriptURL>, Utf16String> const& input)
{
    return input.visit(
        [](Utf16String const& value) { return value; },
        [](auto const& value) { return value->to_string(); });
}

static WebIDL::ExceptionOr<Utf16String> result_from_abi(u8 result, FlatPtr string)
{
    switch (result) {
    case 0:
        return Utf16String::adopt_raw(string);
    case 1:
        return WebIDL::PendingJavaScriptException {};
    case 2:
        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, Utf16String::adopt_raw(string) };
    default:
        VERIFY_NOT_REACHED();
    }
}

// https://w3c.github.io/trusted-types/dist/spec/#process-value-with-a-default-policy-algorithm
WebIDL::ExceptionOr<Optional<TrustedType>> process_value_with_a_default_policy(TrustedTypeName trusted_type_name, HTML::EnvironmentSettingsObject& global_settings_object, Variant<GC::Ref<TrustedHTML>, GC::Ref<TrustedScript>, GC::Ref<TrustedScriptURL>, Utf16String> input, InjectionSink sink)
{
    auto input_abi = input_to_abi(input);
    void* result = nullptr;
    if (web_rust_trusted_types_process_value_with_a_default_policy(to_underlying(trusted_type_name), global_settings_object, input_abi.kind, input_abi.cell, input_abi.string, to_string(sink).into_raw(), &result))
        return WebIDL::PendingJavaScriptException {};
    if (!result)
        return Optional<TrustedType> {};
    switch (trusted_type_name) {
    case TrustedTypeName::TrustedHTML:
        return TrustedType { GC::Ref { *static_cast<TrustedHTML*>(result) } };
    case TrustedTypeName::TrustedScript:
        return TrustedType { GC::Ref { *static_cast<TrustedScript*>(result) } };
    case TrustedTypeName::TrustedScriptURL:
        return TrustedType { GC::Ref { *static_cast<TrustedScriptURL*>(result) } };
    }
    VERIFY_NOT_REACHED();
}

// https://w3c.github.io/trusted-types/dist/spec/#get-trusted-type-compliant-string-algorithm
WebIDL::ExceptionOr<Utf16String> get_trusted_type_compliant_string(TrustedTypeName expected_type, HTML::EnvironmentSettingsObject& global_settings_object, Variant<GC::Ref<TrustedHTML>, GC::Ref<TrustedScript>, GC::Ref<TrustedScriptURL>, Utf16String> input, InjectionSink sink, Utf16View sink_group)
{
    // NB: Steps 1 to 3, so that pages that don't require Trusted Types never call into Rust.
    auto input_is_expected_type = input.visit(
        [&](GC::Ref<TrustedHTML> const&) { return expected_type == TrustedTypeName::TrustedHTML; },
        [&](GC::Ref<TrustedScript> const&) { return expected_type == TrustedTypeName::TrustedScript; },
        [&](GC::Ref<TrustedScriptURL> const&) { return expected_type == TrustedTypeName::TrustedScriptURL; },
        [](Utf16String const&) { return false; });
    if (input_is_expected_type || !does_sink_require_trusted_types(global_settings_object, sink_group, IncludeReportOnlyPolicies::Yes))
        return stringified(input);

    auto input_abi = input_to_abi(input);
    FlatPtr string = 0;
    auto result = web_rust_trusted_types_get_trusted_type_compliant_string(to_underlying(expected_type), global_settings_object, input_abi.kind, input_abi.cell, input_abi.string, to_string(sink).into_raw(), Utf16String::from_utf16(sink_group).into_raw(), &string);
    return result_from_abi(result, string);
}

WebIDL::ExceptionOr<Utf16String> get_trusted_type_compliant_script_text(HTML::EnvironmentSettingsObject& global_settings_object, Utf16String script_text, InjectionSink sink)
{
    if (!does_sink_require_trusted_types(global_settings_object, Script.view(), IncludeReportOnlyPolicies::Yes))
        return script_text;
    FlatPtr string = 0;
    auto result = web_rust_trusted_types_get_trusted_type_compliant_script_text(global_settings_object, move(script_text).into_raw(), to_string(sink).into_raw(), &string);
    return result_from_abi(result, string);
}

// NB: Unless 'script' requires Trusted Types, every step of get_trusted_types_compliant_attribute_value() returns
//     stringified newValue.
static bool attribute_values_require_trusted_types(DOM::Element const& element)
{
    return does_sink_require_trusted_types(HTML::relevant_settings_object(element.document()), Script.view(), IncludeReportOnlyPolicies::Yes);
}

// https://w3c.github.io/trusted-types/dist/spec/#validate-attribute-mutation
WebIDL::ExceptionOr<Utf16String> get_trusted_types_compliant_attribute_value(Utf16FlyString const& attribute_name, Optional<Utf16FlyString> attribute_ns, DOM::Element const& element, Variant<GC::Ref<TrustedHTML>, GC::Ref<TrustedScript>, GC::Ref<TrustedScriptURL>, Utf16String> const& new_value)
{
    // NB: Unless 'script' requires Trusted Types, every step returns stringified newValue.
    if (!attribute_values_require_trusted_types(element))
        return stringified(new_value);

    auto input_abi = input_to_abi(new_value);
    FlatPtr string = 0;
    auto result = web_rust_trusted_types_get_trusted_types_compliant_attribute_value(attribute_name.to_utf16_string().into_raw(),
        attribute_ns.has_value() ? attribute_ns->to_utf16_string().into_raw() : 0,
        element.local_name().to_utf16_string().into_raw(),
        element.namespace_uri().has_value() ? element.namespace_uri()->to_utf16_string().into_raw() : 0,
        HTML::relevant_settings_object(element.document()),
        input_abi.kind,
        input_abi.cell,
        input_abi.string,
        &string);
    return result_from_abi(result, string);
}

}
