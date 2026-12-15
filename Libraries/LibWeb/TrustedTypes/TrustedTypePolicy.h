/*
 * Copyright (c) 2025, Miguel Sacristán Izcue <miguel_tete17@hotmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Utf16String.h>
#include <AK/Variant.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/TrustedTypePolicy.h>
#include <LibWeb/Forward.h>
#include <LibWeb/TrustedTypes/InjectionSink.h>
#include <LibWeb/TrustedTypes/TrustedHTML.h>
#include <LibWeb/WebIDL/ExceptionOr.h>

namespace Web::TrustedTypes {

// https://www.w3.org/TR/trusted-types/#typedefdef-trustedtype
using TrustedType = Variant<
    GC::Ref<TrustedHTML>,
    GC::Ref<TrustedScript>,
    GC::Ref<TrustedScriptURL>>;

enum class TrustedTypeName : u8 {
    TrustedHTML,
    TrustedScript,
    TrustedScriptURL,
};

class TrustedTypePolicy final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(TrustedTypePolicy, trusted_type_policy)
};

// NB: These take the relevant settings object of the global object.
WebIDL::ExceptionOr<Optional<TrustedType>> process_value_with_a_default_policy(TrustedTypeName, HTML::EnvironmentSettingsObject&, Variant<GC::Ref<TrustedHTML>, GC::Ref<TrustedScript>, GC::Ref<TrustedScriptURL>, Utf16String>, InjectionSink);

WebIDL::ExceptionOr<Utf16String> get_trusted_type_compliant_string(TrustedTypeName, HTML::EnvironmentSettingsObject&, Variant<GC::Ref<TrustedHTML>, GC::Ref<TrustedScript>, GC::Ref<TrustedScriptURL>, Utf16String> input, InjectionSink sink, Utf16View sink_group);

// NB: Get Trusted Type compliant string for the text of a script element as it is prepared, which the policies govern
//     whatever world runs, as the element remembers instead whether another world set its text.
WebIDL::ExceptionOr<Utf16String> get_trusted_type_compliant_script_text(HTML::EnvironmentSettingsObject&, Utf16String script_text, InjectionSink sink);

WebIDL::ExceptionOr<Utf16String> get_trusted_types_compliant_attribute_value(Utf16FlyString const& attribute_name, Optional<Utf16FlyString> attribute_ns, DOM::Element const& element, Variant<GC::Ref<TrustedHTML>, GC::Ref<TrustedScript>, GC::Ref<TrustedScriptURL>, Utf16String> const& new_value);

}
