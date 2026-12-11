/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <AK/StdLibExtras.h>
#include <AK/Vector.h>
#include <LibWeb/HTML/AttributeNames.h>
#include <LibWeb/HTML/GlobalEventHandlers.h>
#include <LibWeb/HTML/SanitizerConfiguration.h>
#include <LibWeb/HTML/WindowEventHandlers.h>
#include <LibWeb/TrustedTypes/TrustedHTMLParserOptions.h>

namespace Web::HTML {

// NB: These match the enums of the same names in sanitizer_configuration.rs.
enum class SanitizerConfigurationStatus : u8 {
    Null,
    Configuration,
    Invalid,
};

struct SanitizerStringView {
    ReadonlyBytes latin1;
    ReadonlySpan<u16> utf16;
};

extern "C" {
void web_rust_sanitizer_configuration_retain(void const*);
void web_rust_sanitizer_configuration_release(void const*);
SanitizerConfigurationStatus web_rust_get_a_sanitizer_config_from_options(TrustedTypes::TrustedHTMLParserOptions const*, bool safe, void const** out_configuration);
bool web_rust_sanitizer_config_allows_comments(void const*);
bool web_rust_sanitizer_config_allows_processing_instruction_target(void const*, SanitizerStringView);
SanitizerAction web_rust_sanitizer_action_for_element_name(void const*, FlatPtr name, FlatPtr namespace_);
bool web_rust_sanitizer_config_allows_attribute(void const*, FlatPtr name, FlatPtr namespace_, SanitizerStringView, FlatPtr element_name, FlatPtr element_namespace);
void web_sanitizer_event_handler_content_attributes(ReadonlySpan<FlatPtr>*);
}

SanitizerConfiguration::SanitizerConfiguration(void const* configuration)
    : m_configuration(configuration)
{
    VERIFY(m_configuration);
}

SanitizerConfiguration::SanitizerConfiguration(SanitizerConfiguration const& other)
    : m_configuration(other.m_configuration)
{
    if (m_configuration)
        web_rust_sanitizer_configuration_retain(m_configuration);
}

SanitizerConfiguration::SanitizerConfiguration(SanitizerConfiguration&& other)
    : m_configuration(exchange(other.m_configuration, nullptr))
{
}

SanitizerConfiguration& SanitizerConfiguration::operator=(SanitizerConfiguration const& other)
{
    if (this != &other) {
        if (other.m_configuration)
            web_rust_sanitizer_configuration_retain(other.m_configuration);
        web_rust_sanitizer_configuration_release(m_configuration);
        m_configuration = other.m_configuration;
    }
    return *this;
}

SanitizerConfiguration& SanitizerConfiguration::operator=(SanitizerConfiguration&& other)
{
    if (this != &other) {
        web_rust_sanitizer_configuration_release(m_configuration);
        m_configuration = exchange(other.m_configuration, nullptr);
    }
    return *this;
}

SanitizerConfiguration::~SanitizerConfiguration()
{
    web_rust_sanitizer_configuration_release(m_configuration);
}

void const* SanitizerConfiguration::rust_configuration() const
{
    VERIFY(m_configuration);
    return m_configuration;
}

WebIDL::ExceptionOr<Optional<SanitizerConfiguration>> get_a_sanitizer_config_from_options(GC::Ref<TrustedTypes::TrustedHTMLParserOptions> options, SanitizerSafety safety)
{
    void const* configuration = nullptr;
    switch (web_rust_get_a_sanitizer_config_from_options(options.ptr(), safety == SanitizerSafety::Safe, &configuration)) {
    case SanitizerConfigurationStatus::Null:
        return Optional<SanitizerConfiguration> {};
    case SanitizerConfigurationStatus::Configuration:
        return Optional<SanitizerConfiguration> { SanitizerConfiguration { configuration } };
    case SanitizerConfigurationStatus::Invalid:
        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "Sanitizer configuration is not valid"_utf16 };
    }
    VERIFY_NOT_REACHED();
}

static SanitizerStringView to_string_view(Utf16View value)
{
    if (value.has_latin1_storage())
        return { value.latin1_span(), {} };
    auto units = value.utf16_span();
    return { {}, { reinterpret_cast<u16 const*>(units.data()), units.size() } };
}

bool sanitizer_config_allows_comments(SanitizerConfiguration const& configuration)
{
    return web_rust_sanitizer_config_allows_comments(configuration.rust_configuration());
}

bool sanitizer_config_allows_processing_instruction_target(Utf16View const& target, SanitizerConfiguration const& configuration)
{
    return web_rust_sanitizer_config_allows_processing_instruction_target(configuration.rust_configuration(), to_string_view(target));
}

SanitizerAction sanitizer_action_for_element_name(Utf16FlyString const& local_name, Optional<Utf16FlyString> const& namespace_, SanitizerConfiguration const& configuration)
{
    return web_rust_sanitizer_action_for_element_name(configuration.rust_configuration(), local_name.raw_identity(), namespace_.has_value() ? namespace_->raw_identity() : 0);
}

bool sanitizer_config_allows_attribute(Utf16FlyString const& local_name, Optional<Utf16FlyString> const& namespace_, Utf16View const& value, Utf16FlyString const& element_local_name, Optional<Utf16FlyString> const& element_namespace, SanitizerConfiguration const& configuration)
{
    return web_rust_sanitizer_config_allows_attribute(configuration.rust_configuration(), local_name.raw_identity(), namespace_.has_value() ? namespace_->raw_identity() : 0, to_string_view(value), element_local_name.raw_identity(), element_namespace.has_value() ? element_namespace->raw_identity() : 0);
}

static auto const& event_handler_content_attributes()
{
    struct Attributes {
        Vector<Utf16String> names;
        Vector<FlatPtr> representations;
    };
    static NeverDestroyed<Attributes const> attributes { [] {
        Attributes attributes;
#define __ENUMERATE(attribute_name, event_name) \
    attributes.names.append(HTML::AttributeNames::attribute_name.to_utf16_string());
        ENUMERATE_GLOBAL_EVENT_HANDLERS(__ENUMERATE)
        ENUMERATE_WINDOW_EVENT_HANDLERS(__ENUMERATE)
#undef __ENUMERATE
        attributes.names.append("onbegin"_utf16);
        attributes.names.append("onend"_utf16);
        attributes.names.append("onrepeat"_utf16);
        attributes.representations.ensure_capacity(attributes.names.size());
        for (auto const& name : attributes.names)
            attributes.representations.unchecked_append(name.raw_identity());
        return attributes;
    }() };
    return *attributes;
}

void web_sanitizer_event_handler_content_attributes(ReadonlySpan<FlatPtr>* names)
{
    *names = event_handler_content_attributes().representations;
}

}
