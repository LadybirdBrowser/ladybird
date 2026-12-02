/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/HTML/TokenizedFeatures.h>

namespace Web::HTML {

// NB: libweb_rust runs the algorithms, see Rust/src/html/tokenized_features.rs.

template<typename Callback>
static decltype(auto) with_code_units(Utf16View string, Callback callback)
{
    if (string.has_latin1_storage())
        return callback(string.latin1_span().data(), nullptr, string.length_in_code_units());
    return callback(nullptr, reinterpret_cast<u16 const*>(string.utf16_span().data()), string.length_in_code_units());
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-window-open-features-tokenize
TokenizedFeature::Map tokenize_open_features(Utf16View features)
{
    TokenizedFeature::Map tokenized_features;
    with_code_units(features, [&](u8 const* latin1, u16 const* utf16, size_t length) {
        DOM::RustFFI::rust_html_tokenize_open_features(latin1, utf16, length, &tokenized_features, [](void* tokenized_features, size_t name, size_t value) {
            static_cast<TokenizedFeature::Map*>(tokenized_features)->set(Utf16String::adopt_raw(name), Utf16String::adopt_raw(value));
        });
    });
    return tokenized_features;
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-window-open-features-parse-boolean
template<Enum T>
T parse_boolean_feature(Utf16View value)
{
    auto parsed = with_code_units(value, [](u8 const* latin1, u16 const* utf16, size_t length) {
        return DOM::RustFFI::rust_html_parse_boolean_feature(latin1, utf16, length);
    });
    return parsed ? T::Yes : T::No;
}

template TokenizedFeature::NoOpener parse_boolean_feature<TokenizedFeature::NoOpener>(Utf16View value);
template TokenizedFeature::NoReferrer parse_boolean_feature<TokenizedFeature::NoReferrer>(Utf16View value);

// https://html.spec.whatwg.org/multipage/window-object.html#popup-window-is-requested
TokenizedFeature::Popup check_if_a_popup_window_is_requested(TokenizedFeature::Map const& tokenized_features)
{
    auto requested = DOM::RustFFI::rust_html_check_if_a_popup_window_is_requested(&tokenized_features, tokenized_features.is_empty(),
        [](void const* tokenized_features, u8 const* name, size_t name_length, size_t* value) {
            auto const& map = *static_cast<TokenizedFeature::Map const*>(tokenized_features);
            auto feature = map.find(Utf16View::from_ascii({ reinterpret_cast<char const*>(name), name_length }));
            if (feature == map.end())
                return false;
            *value = feature->value.raw_identity();
            return true;
        });
    return requested ? TokenizedFeature::Popup::Yes : TokenizedFeature::Popup::No;
}

}
