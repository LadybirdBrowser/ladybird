/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/CharacterTypes.h>
#include <AK/StringBuilder.h>
#include <LibURL/ExtensionScheme.h>
#include <LibWebView/ExternalURLHandler.h>

namespace WebView {

static constexpr Array denied_schemes {
    "afp"sv,
    "applescript"sv,
    "data"sv,
    "disk"sv,
    "disks"sv,
    "file"sv,
    "hcp"sv,
    "htp"sv,
    "htps"sv,
    "ie.http"sv,
    "iehistory"sv,
    "ierss"sv,
    "ile"sv,
    "javascript"sv,
    "le"sv,
    "mk"sv,
    "moz-icon"sv,
    "ms-cxh"sv,
    "ms-cxh-full"sv,
    "ms-help"sv,
    "ms-msdt"sv,
    "nntp"sv,
    "ps"sv,
    "res"sv,
    "search"sv,
    "search-ms"sv,
    "shell"sv,
    "tps"sv,
    "ttp"sv,
    "ttps"sv,
    "vbscript"sv,
    "view-source"sv,
    "vnd.ms.radio"sv,
};

bool ExternalURLRequestPolicy::is_denied_scheme(StringView scheme)
{
    // Block all single-letter schemes.
    if (scheme.length() == 1)
        return true;
    // WebExtension URLs belong to the browser alone.
    if (URL::is_extension_scheme(scheme))
        return true;
    return denied_schemes.contains_slow(scheme);
}

Optional<ByteString> escape_url_for_external_command(URL::URL const& url)
{
    // https://www.rfc-editor.org/rfc/rfc3986#section-2
    static constexpr auto reserved_and_unreserved_punctuation = ":/?#[]@!$&'()*+,;=-._~"sv;

    auto serialized = url.serialize().to_byte_string();
    if (serialized.contains("%00"sv))
        return {};

    StringBuilder builder;
    for (size_t i = 0; i < serialized.length(); ++i) {
        auto byte = static_cast<u8>(serialized[i]);
        auto begins_escape = byte == '%' && i + 2 < serialized.length()
            && is_ascii_hex_digit(serialized[i + 1]) && is_ascii_hex_digit(serialized[i + 2]);
        if (begins_escape || is_ascii_alphanumeric(byte) || reserved_and_unreserved_punctuation.contains(static_cast<char>(byte)))
            builder.append(static_cast<char>(byte));
        else
            builder.appendff("%{:02X}", byte);
    }
    return builder.to_byte_string();
}

static constexpr auto request_allowance_lifetime = AK::Duration::from_seconds(5);

ExternalURLAction ExternalURLRequestPolicy::decide(URL::URL const& url, bool has_transient_activation, MonotonicTime now)
{
    if (is_denied_scheme(url.scheme()))
        return ExternalURLAction::Block;

    if (!m_request_allowance.has_value())
        return ExternalURLAction::Block;

    if (now - m_request_allowance->granted_at > request_allowance_lifetime) {
        m_request_allowance.clear();
        return ExternalURLAction::Block;
    }

    if (m_request_allowance->source == ExternalURLRequestSource::BrowserUI
        && m_request_allowance->expected_url != url)
        return ExternalURLAction::Block;

    // Don't prompt when the user activated a mailto: link. This matches other browsers.
    if (url.scheme() == "mailto"sv
        && (has_transient_activation || m_request_allowance->source == ExternalURLRequestSource::BrowserUI))
        return ExternalURLAction::Launch;

    return ExternalURLAction::Prompt;
}

Optional<ExternalURLRequestSource> ExternalURLRequestPolicy::take_request_allowance()
{
    if (!m_request_allowance.has_value())
        return {};
    return m_request_allowance.release_value().source;
}

void ExternalURLRequestPolicy::clear_page_request_allowance()
{
    if (m_request_allowance.has_value() && m_request_allowance->source == ExternalURLRequestSource::Page)
        m_request_allowance.clear();
}

}
