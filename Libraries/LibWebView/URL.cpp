/*
 * Copyright (c) 2023-2025, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2023, Cameron Youell <cameronyouell@gmail.com>
 * Copyright (c) 2025, Manuel Zahariev <manuel@duck.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <AK/AnyOf.h>
#include <AK/Array.h>
#include <AK/CharacterTypes.h>
#include <AK/Debug.h>
#include <AK/IPv4Address.h>
#include <AK/IPv6Address.h>
#include <AK/LexicalPath.h>
#include <AK/String.h>
#include <AK/StringBuilder.h>
#include <AK/Utf8View.h>
#include <LibCore/MimeData.h>
#include <LibFileSystem/FileSystem.h>
#include <LibRequests/RequestClient.h>
#include <LibURL/Parser.h>
#include <LibURL/PublicSuffixData.h>
#include <LibUnicode/CharacterTypes.h>
#include <LibUnicode/IDNA.h>
#include <LibWebCommon/Fetch/Infrastructure/URL.h>
#include <LibWebCommon/WebView/HostDisplay.h>
#include <LibWebView/Application.h>
#include <LibWebView/Autocomplete.h>
#include <LibWebView/ExternalURLHandler.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/URL.h>

namespace WebView {

bool is_url_handled_internally(URL::URL const& url)
{
    return Web::Fetch::Infrastructure::is_fetch_scheme(url.scheme());
}

static bool has_valid_explicit_port(StringView input)
{
    auto authority_end = input.find_any_of("/\\?#"sv).value_or(input.length());
    auto authority = input.substring_view(0, authority_end);

    Optional<size_t> port_separator;
    if (authority.starts_with('[')) {
        auto closing_bracket = authority.find(']');
        if (!closing_bracket.has_value() || *closing_bracket + 1 >= authority.length() || authority[*closing_bracket + 1] != ':')
            return false;
        port_separator = *closing_bracket + 1;
    } else {
        port_separator = authority.find_last(':');
        if (!port_separator.has_value())
            return false;
    }

    auto port = authority.substring_view(*port_separator + 1);
    if (port.is_empty())
        return false;
    for (auto byte : port.bytes()) {
        if (!is_ascii_digit(byte))
            return false;
    }

    auto url = URL::Parser::basic_parse(MUST(String::formatted("https://{}", input)));
    return url.has_value() && url->scheme() == "https"sv;
}

// AD-HOC: When guessing the scheme for schemeless input, we prefer "https" — except for hosts that can't generally
//         obtain publicly-trusted TLS certs, and whose traffic never leaves the machine: loopback addresses and
//         localhost names (which the Secure Contexts spec treats as "potentially trustworthy", even over plain http),
//         as well as the unspecified addresses 0.0.0.0 and [::] (which reach loopback in practice), and private-use and
//         link-local addresses. Gecko and Blink likewise exempt all of those hosts from their HTTPS-upgrade machinery.
//         Names without a known public suffix (a single label such as "devbox", or a name under .local, .internal,
//         or .lan) are exempt too, as only a local network or the machine itself can resolve them.
static bool should_guess_http_scheme_for_host(URL::Host const& host)
{
    if (host.is_loopback_or_localhost())
        return true;

    if (host.is_domain()) {
        auto const& domain = host.get<String>();
        return !URL::PublicSuffixData::find_matching_public_suffix(domain, URL::PublicSuffixData::IncludeStarRule::No).has_value();
    }

    // NOTE: For hosts produced by the URL parser, to_u32() is the URL spec's IPv4 number — with the first octet in the
    //       most-significant byte.
    if (host.has<IPv4Address>()) {
        u32 const value = host.get<IPv4Address>().to_u32();
        return (value >> 24) == 0x00    // 0.0.0.0/8: "this network" (RFC 791).
            || (value >> 24) == 0x0a    // 10.0.0.0/8: private use (RFC 1918).
            || (value >> 20) == 0xac1   // 172.16.0.0/12: private use (RFC 1918).
            || (value >> 16) == 0xc0a8  // 192.168.0.0/16: private use (RFC 1918).
            || (value >> 16) == 0xa9fe; // 169.254.0.0/16: link-local (RFC 3927).
    }

    if (host.has<IPv6Address>()) {
        auto const& address = host.get<IPv6Address>();
        return address.is_zero()                // [::]: the unspecified address.
            || (address[0] & 0xfe00) == 0xfc00  // fc00::/7: unique local (RFC 4193).
            || (address[0] & 0xffc0) == 0xfe80; // fe80::/10: link-local (RFC 4291).
    }

    return false;
}

// The URL parser accepts abbreviated IPv4 addresses, so numeric text such as "88" parses as 0.0.0.88. Text without a
// scheme or a port is only taken for an IPv4 address when all four parts are there.
static bool is_abbreviated_ipv4_hostname(StringView text)
{
    auto hostname_end = text.find_any_of(":/\\?#"sv).value_or(text.length());
    auto hostname = text.substring_view(0, hostname_end);
    auto host = URL::Parser::parse_host(hostname);
    if (!host.has_value() || !host->has<IPv4Address>())
        return false;
    auto parts = hostname.split_view('.', SplitBehavior::KeepEmpty);
    return parts.size() != 4 || any_of(parts, [](auto part) { return part.is_empty(); });
}

Optional<String> single_label_hostname(StringView input)
{
    if (input.is_empty() || input.contains('.') || input.starts_with('-') || input.ends_with('-'))
        return {};
    constexpr Unicode::IDNA::ToAsciiOptions options {
        .check_hyphens = Unicode::IDNA::CheckHyphens::No,
        .use_std3_ascii_rules = Unicode::IDNA::UseStd3AsciiRules::Yes,
    };
    auto ascii = Unicode::IDNA::to_ascii(Utf8View { input }, options);
    if (ascii.is_error() || ascii.value().contains('.') || ascii.value().starts_with('-') || ascii.value().ends_with('-'))
        return {};
    auto host = URL::Parser::parse_host(ascii.value());
    if (!host.has_value() || !host->is_domain())
        return {};
    return ascii.release_value();
}

Optional<URL::URL> single_word_search_url(StringView input)
{
    auto hostname = single_label_hostname(input);
    if (!hostname.has_value())
        return {};
    return URL::Parser::basic_parse(MUST(String::formatted("http://{}/", *hostname)));
}

void check_single_word_search(StringView input, BrowsingSession& session, Function<void(URL::URL)> on_resolved)
{
    auto url = single_word_search_url(input);
    if (!url.has_value())
        return;

    auto instance = Application::request_server_manager().browser_instance(session);
    if (instance.is_error() || !instance.value()->ui_client().is_open())
        return;

    ByteString host = url->serialized_host();
    instance.value()->ui_client().probe_host(host, [url = url.release_value(), on_resolved = move(on_resolved)](Vector<ByteString> addresses, ByteString) mutable {
        if (!addresses.is_empty())
            on_resolved(move(url));
    });
}

static bool has_single_label_host_and_path(StringView input)
{
    auto slash = input.find('/');
    if (!slash.has_value() || any_of(input, [](auto ch) { return is_ascii_space(ch); }))
        return false;
    if (!input.ends_with('/') && !input.contains('?') && !input.contains('#'))
        return false;
    return single_label_hostname(input.substring_view(0, *slash)).has_value();
}

static Optional<URL::URL> file_url_for_existing_path(StringView path)
{
    if (!FileSystem::exists(path))
        return {};
    auto real_path = FileSystem::real_path(path);
    if (real_path.is_error())
        return {};
    return URL::create_with_file_scheme(real_path.value());
}

ClassifiedUserInput classify_user_input(StringView location, AppendTLD append_tld)
{
    location = location.trim_whitespace();

    // NB: Typed text names a file only by an absolute path, as the user cannot see the working directory that a
    //     relative path is resolved against: "home" would go to /home when the browser runs from the root directory.
    // NB: Looking for a file on a network share contacts the server, and text that nobody typed gets here too, such as
    //     the suggestions of a search engine.
    if (LexicalPath::is_absolute_path(location) && !LexicalPath::canonicalized_path(location).starts_with("\\\\"sv)) {
        if (auto url = file_url_for_existing_path(location); url.has_value())
            return { UserInputClassification::InternalURL, url.release_value() };
    }

    return classify_user_input_ignoring_local_files(location, append_tld);
}

ClassifiedUserInput classify_user_input_ignoring_local_files(StringView location, AppendTLD append_tld)
{
    location = location.trim_whitespace();

    bool https_scheme_was_guessed = false;
    bool input_has_explicit_port = false;
    bool single_label_host_with_path = false;
    ByteString schemeless_location;

    auto url = URL::create_with_url_or_path(location);
    // These known schemes do not use an authority, so recognize them before
    // testing whether the text could instead be a host and port.
    auto has_known_external_scheme = url.has_value() && url->scheme().is_one_of("geo"sv, "mailto"sv, "sms"sv, "tel"sv);

    if (url.has_value() && is_url_handled_internally(*url)) {
        // Continue below to apply the existing domain and public suffix checks.
    } else if (url.has_value() && ExternalURLRequestPolicy::is_denied_scheme(url->scheme()) && !has_valid_explicit_port(location)) {
        return {};
    } else if (has_known_external_scheme) {
        return { UserInputClassification::ExternalURL, move(url) };
    } else if (has_valid_explicit_port(location)) {
        schemeless_location = location;
        url = URL::create_with_url_or_path(ByteString::formatted("https://{}", location));
        if (!url.has_value())
            return {};

        https_scheme_was_guessed = true;
        input_has_explicit_port = true;
    } else if (url.has_value()) {
        return { UserInputClassification::ExternalURL, move(url) };
    } else if (is_abbreviated_ipv4_hostname(location)) {
        // NB: With a port, the text is taken for an address all the same.
        return {};
    } else {
        schemeless_location = location;

        // AD-HOC: A bare IPv6 address can't be a URL host until it's wrapped in square brackets. Wrap it here, so that
        //         e.g., "::1" becomes a navigation — instead of falling through to a search. Chromium's omnibox
        //         likewise classifies bare IPv6 addresses as navigations.
        if (auto ipv6_address = IPv6Address::from_string(location); ipv6_address.has_value())
            schemeless_location = ByteString::formatted("[{}]", MUST(ipv6_address->to_string()));

        url = URL::create_with_url_or_path(ByteString::formatted("https://{}", schemeless_location));
        if (!url.has_value())
            return {};

        https_scheme_was_guessed = true;
    }

    if (!is_url_handled_internally(*url))
        return {};

    if (auto const& host = url->host(); host.has_value() && host->is_domain()) {
        auto const& domain = host->get<String>();

        if (domain.contains('"'))
            return {};

        // https://datatracker.ietf.org/doc/html/rfc2606
        static constexpr Array RESERVED_TLDS { ".test"sv, ".example"sv, ".invalid"sv, ".localhost"sv };
        bool has_reserved_tld = any_of(RESERVED_TLDS, [&](StringView const& tld) { return domain.byte_count() > tld.length() && domain.ends_with_bytes(tld); });

        if (!has_reserved_tld) {
            auto public_suffix = URL::PublicSuffixData::find_matching_public_suffix(domain, URL::PublicSuffixData::IncludeStarRule::No);
            if (!public_suffix.has_value() || *public_suffix == domain) {
                if (append_tld == AppendTLD::Yes)
                    url->set_host(URL::Host { MUST(String::formatted("{}.com", domain)) });
                else if (https_scheme_was_guessed && !host->is_loopback_or_localhost() && !input_has_explicit_port) {
                    if (!has_single_label_host_and_path(location))
                        return {};
                    single_label_host_with_path = true;
                }
            }
        }
    }

    // AD-HOC: We guessed "https" above without knowing the host. Now that the host is known, guess "http" instead where
    //         https can't reasonably work. Reparsing the input keeps intact a port that's default for one scheme but
    //         not the other. An AppendTLD::Yes rewrite above never produces a host for which this branch is taken — so,
    //         the rewrite can't be lost by reparsing.
    if (https_scheme_was_guessed && url->host().has_value() && (single_label_host_with_path || should_guess_http_scheme_for_host(*url->host())))
        url = URL::create_with_url_or_path(ByteString::formatted("http://{}", schemeless_location));

    return { UserInputClassification::InternalURL, move(url) };
}

Optional<URL::URL> sanitize_url(StringView location, Optional<SearchEngine> const& search_engine, AppendTLD append_tld)
{
    location = location.trim_whitespace();

    auto classified_input = classify_user_input(location, append_tld);
    if (classified_input.classification == UserInputClassification::InternalURL)
        return classified_input.url;

    if (!search_engine.has_value())
        return {};

    return URL::Parser::basic_parse(search_engine->format_search_query_for_navigation(location));
}

bool location_looks_like_url(StringView location, AppendTLD append_tld)
{
    switch (classify_user_input(location, append_tld).classification) {
    case UserInputClassification::InternalURL:
    case UserInputClassification::ExternalURL:
        return true;
    case UserInputClassification::Search:
        return false;
    }
    VERIFY_NOT_REACHED();
}

static bool is_scheme(StringView text)
{
    return !text.is_empty() && is_ascii_alpha(text[0]) && all_of(text, [](char character) {
        return is_ascii_alphanumeric(character) || first_is_one_of(character, '+', '-', '.');
    });
}

StringView address_text_without_scheme(StringView text)
{
    auto scheme_end = text.find("://"sv);
    if (!scheme_end.has_value() || !is_scheme(text.substring_view(0, *scheme_end)))
        return text;
    return text.substring_view(*scheme_end + 3);
}

Optional<URL::URL> url_from_text(StringView text)
{
    auto trimmed_text = text.trim_whitespace();
    if (trimmed_text.is_empty() || trimmed_text.is_whitespace())
        return {};

    // NB: Text that starts with a port, path, query or fragment has no host to go to.
    if (trimmed_text.starts_with('.') || trimmed_text.starts_with('/') || trimmed_text.starts_with('\\') || trimmed_text.starts_with(':') || trimmed_text.starts_with('?') || trimmed_text.starts_with('#'))
        return {};

    // NB: Selected numbers such as "12:30" aren't addresses either, even though they look like a host and a port.
    if (is_abbreviated_ipv4_hostname(trimmed_text))
        return {};

    return sanitize_url(trimmed_text);
}

bool autocomplete_url_can_complete(StringView query, StringView suggestion)
{
    auto suggestion_url = URL::Parser::basic_parse(suggestion);
    if (query.is_empty() || !suggestion_url.has_value())
        return false;

    auto can_complete_form = [&](StringView form) {
        if (form.ends_with('/'))
            form = form.substring_view(0, form.length() - 1);
        return form.length() > query.length()
            && form.starts_with(query, CaseSensitivity::CaseInsensitive);
    };

    auto can_complete_address = [&](StringView address) {
        if (can_complete_form(address))
            return true;

        if (!suggestion_url->scheme().is_one_of("http"sv, "https"sv))
            return false;

        auto scheme_end = address.find("://"sv);
        VERIFY(scheme_end.has_value());
        auto without_scheme = address.substring_view(*scheme_end + 3);
        if (can_complete_form(without_scheme))
            return true;

        if (without_scheme.starts_with("www."sv, CaseSensitivity::CaseInsensitive)) {
            if (can_complete_form(without_scheme.substring_view(4)))
                return true;

            StringBuilder without_www;
            without_www.append(address.substring_view(0, *scheme_end + 3));
            without_www.append(without_scheme.substring_view(4));
            if (can_complete_form(without_www.string_view()))
                return true;
        }

        return false;
    };

    auto serialized_suggestion = suggestion_url->serialize();
    auto decoded_suggestion = url_for_editing(*suggestion_url);
    return (decoded_suggestion != serialized_suggestion && can_complete_address(decoded_suggestion))
        || can_complete_address(serialized_suggestion);
}

Vector<URL::URL> sanitize_urls(ReadonlySpan<ByteString> raw_urls)
{
    Vector<URL::URL> sanitized_urls;
    sanitized_urls.ensure_capacity(raw_urls.size());

    for (auto const& raw_url : raw_urls) {
        // NB: A command-line argument may name a file relative to the working directory.
        auto url = file_url_for_existing_path(raw_url);
        if (!url.has_value())
            url = sanitize_url(raw_url);
        if (url.has_value())
            sanitized_urls.unchecked_append(url.release_value());
    }

    if (sanitized_urls.is_empty())
        sanitized_urls.append(Application::settings().new_tab_page_url());

    return sanitized_urls;
}

static void append_authority(StringBuilder& builder, URL::URL const& url, StringView host)
{
    if (!url.username().is_empty() || !url.password().is_empty()) {
        builder.append(url.username());
        if (!url.password().is_empty()) {
            builder.append(':');
            builder.append(url.password());
        }
        builder.append('@');
    }

    builder.append(host);

    if (url.port().has_value())
        builder.appendff(":{}", *url.port());
}

String authority_for_display(URL::URL const& url)
{
    auto host = host_for_display(*url.host());
    auto host_view = host.bytes_as_string_view();
    if (host_view.starts_with("www."sv, CaseSensitivity::CaseInsensitive))
        host_view = host_view.substring_view(4);

    StringBuilder builder;
    append_authority(builder, url, host_view);
    return MUST(builder.to_string());
}

static Optional<u8> percent_encoded_byte_at(StringView input, size_t offset)
{
    if (offset + 2 >= input.length() || input[offset] != '%')
        return {};
    if (!is_ascii_hex_digit(input[offset + 1]) || !is_ascii_hex_digit(input[offset + 2]))
        return {};
    return static_cast<u8>((parse_ascii_hex_digit(input[offset + 1]) << 4) | parse_ascii_hex_digit(input[offset + 2]));
}

static bool is_safe_to_display_decoded(u32 code_point)
{
    static auto const other = Unicode::general_category_from_string("C"sv).value();

    // These are blank, or could pass for part of the browser's interface.
    if (first_is_one_of(code_point, 0x2800u, 0xFFFCu, 0x1F6E1u) || (code_point >= 0x1F50F && code_point <= 0x1F513))
        return false;

    return !Unicode::code_point_has_general_category(code_point, other)
        && !Unicode::code_point_has_white_space_property(code_point)
        && !Unicode::code_point_has_default_ignorable_code_point_property(code_point);
}

static bool append_decoded_code_point_for_display(StringBuilder& builder, StringView input, size_t& offset)
{
    Array<u8, 4> bytes;
    size_t byte_count = 0;
    for (; byte_count < bytes.size(); ++byte_count) {
        auto byte = percent_encoded_byte_at(input, offset + byte_count * 3);
        if (!byte.has_value())
            break;
        bytes[byte_count] = *byte;
    }
    if (byte_count == 0)
        return false;

    Utf8View encoded_text { StringView { bytes.span().trim(byte_count) } };
    auto code_point_length = encoded_text.begin().underlying_code_point_length_in_bytes();
    auto code_point = encoded_text.substring_view(0, code_point_length);
    if (code_point_length == 1 || !code_point.validate(AllowLonelySurrogates::No) || !is_safe_to_display_decoded(*code_point.begin()))
        return false;

    builder.append(code_point.as_string());
    offset += code_point_length * 3;
    return true;
}

static void append_decoded_for_display(StringBuilder& builder, StringView input)
{
    for (size_t offset = 0; offset < input.length();) {
        if (append_decoded_code_point_for_display(builder, input, offset))
            continue;
        builder.append(input[offset]);
        ++offset;
    }
}

static void append_query_and_fragment_for_display(StringBuilder& builder, URL::URL const& url)
{
    if (url.query().has_value()) {
        builder.append('?');
        append_decoded_for_display(builder, *url.query());
    }

    if (url.fragment().has_value()) {
        builder.append('#');
        append_decoded_for_display(builder, *url.fragment());
    }
}

static bool starts_with_right_to_left_text(StringView text)
{
    for (auto code_point : Utf8View { text }) {
        switch (Unicode::bidirectional_class(code_point)) {
        case Unicode::BidiClass::LeftToRight:
            return false;
        case Unicode::BidiClass::RightToLeft:
        case Unicode::BidiClass::RightToLeftArabic:
            return true;
        default:
            break;
        }
    }
    return false;
}

static bool ends_with_right_to_left_text(StringView text)
{
    auto ends_with_right_to_left_text = false;
    for (auto code_point : Utf8View { text }) {
        switch (Unicode::bidirectional_class(code_point)) {
        case Unicode::BidiClass::LeftToRight:
            ends_with_right_to_left_text = false;
            break;
        case Unicode::BidiClass::RightToLeft:
        case Unicode::BidiClass::RightToLeftArabic:
            ends_with_right_to_left_text = true;
            break;
        default:
            break;
        }
    }
    return ends_with_right_to_left_text;
}

static String path_query_and_fragment_for_display(URL::URL const& url, StringView authority)
{
    StringBuilder builder;
    append_decoded_for_display(builder, url.serialize_path());
    append_query_and_fragment_for_display(builder, url);

    // Right-to-left text on both sides of the slash after the host would be drawn as one run, with the path first.
    if (ends_with_right_to_left_text(authority) && starts_with_right_to_left_text(builder.string_view())) {
        builder.clear();
        builder.append(url.serialize_path());
        if (url.query().has_value())
            builder.appendff("?{}", *url.query());
        if (url.fragment().has_value())
            builder.appendff("#{}", *url.fragment());
    }

    return MUST(builder.to_string());
}

String url_for_display(URL::URL const& url)
{
    if (!url.scheme().is_one_of("http"sv, "https"sv))
        return url_for_editing(url);

    auto authority = authority_for_display(url);

    StringBuilder builder;
    builder.append(authority);

    if (url.serialize_path() != "/"sv || url.query().has_value() || url.fragment().has_value())
        builder.append(path_query_and_fragment_for_display(url, authority));

    // The scheme keeps an address that would start with right-to-left text laid out from left to right.
    if (starts_with_right_to_left_text(builder.string_view()))
        return url_for_editing(url);

    return MUST(builder.to_string());
}

String url_for_editing(URL::URL const& url)
{
    if (!url.scheme().is_one_of("file"sv, "http"sv, "https"sv))
        return url.serialize();

    StringBuilder authority;
    append_authority(authority, url, host_for_display(*url.host()));

    StringBuilder builder;
    builder.append(url.scheme());
    builder.append("://"sv);
    builder.append(authority.string_view());
    builder.append(path_query_and_fragment_for_display(url, authority.string_view()));
    return MUST(builder.to_string());
}

String url_for_matching(URL::URL const& url)
{
    if (!url.scheme().is_one_of("file"sv, "http"sv, "https"sv))
        return url.serialize();

    StringBuilder builder;
    builder.append(url.scheme());
    builder.append("://"sv);
    append_authority(builder, url, host_for_display(*url.host()));
    append_decoded_for_display(builder, url.serialize_path());
    append_query_and_fragment_for_display(builder, url);
    return MUST(builder.to_string());
}

static StringView host_and_port_of_address_text(StringView text)
{
    auto authority = address_text_without_scheme(text);
    authority = authority.substring_view(0, authority.find_any_of("/?#"sv).value_or(authority.length()));
    return authority.substring_view(authority.find_last('@').map([](auto index) { return index + 1; }).value_or(0));
}

static size_t offset_in_text(StringView text, StringView part)
{
    return static_cast<size_t>(part.characters_without_null_termination() - text.characters_without_null_termination());
}

String address_text_for_editing(StringView text)
{
    auto host_offset = offset_in_text(text, host_and_port_of_address_text(text));

    StringBuilder builder;
    builder.append(text.substring_view(0, host_offset));
    append_decoded_for_display(builder, text.substring_view(host_offset));
    return MUST(builder.to_string());
}

static Optional<String> address_text_with_host_in_ascii(StringView text)
{
    auto host = host_and_port_of_address_text(text);
    if (auto port_separator = host.find_last(':'); port_separator.has_value() && all_of(host.substring_view(*port_separator + 1), is_ascii_digit))
        host = host.substring_view(0, *port_separator);
    if (host.is_ascii() || any_of(host, is_ascii_space))
        return {};

    auto parsed_host = URL::Parser::parse_host(host);
    if (!parsed_host.has_value() || !parsed_host->is_domain())
        return {};

    auto host_offset = offset_in_text(text, host);
    StringBuilder builder;
    builder.append(URL::percent_encode(text.substring_view(0, host_offset), URL::PercentEncodeSet::C0Control));
    builder.append(parsed_host->serialize());
    builder.append(URL::percent_encode(text.substring_view(host_offset + host.length()), URL::PercentEncodeSet::C0Control));
    return MUST(builder.to_string());
}

Vector<String> serialized_forms_of_address_text(StringView text)
{
    if (text.is_ascii())
        return {};

    Vector<String> forms;
    if (auto form = address_text_with_host_in_ascii(text); form.has_value())
        forms.append(form.release_value());
    forms.append(URL::percent_encode(text, URL::PercentEncodeSet::C0Control));
    return forms;
}

static URLParts break_internal_url_into_parts(URL::URL const& url, StringView url_string)
{
    auto scheme = url_string.substring_view(0, url.scheme().length() + ":"sv.length());
    auto path = url_string.substring_view(scheme.length());

    return URLParts { scheme, path, {} };
}

static URLParts break_file_url_into_parts(URL::URL const& url, StringView url_string)
{
    auto scheme = url_string.substring_view(0, url.scheme().length() + "://"sv.length());
    auto path = url_string.substring_view(scheme.length());

    return URLParts { scheme, path, {} };
}

struct LabelSeparator {
    size_t offset { 0 };
    size_t length { 0 };
};

static Optional<LabelSeparator> last_label_separator(StringView domain)
{
    static constexpr auto full_stop = "."sv;
    static constexpr auto percent_encoded_full_stop = "%2E"sv;
    static constexpr auto ideographic_full_stop = "\u3002"sv;
    static constexpr auto fullwidth_full_stop = "\uFF0E"sv;
    static constexpr auto halfwidth_ideographic_full_stop = "\uFF61"sv;

    for (auto offset = domain.length(); offset-- > 0;) {
        auto remaining_domain = domain.substring_view(offset);
        for (auto separator : { full_stop, percent_encoded_full_stop, ideographic_full_stop, fullwidth_full_stop, halfwidth_ideographic_full_stop }) {
            if (remaining_domain.starts_with(separator, CaseSensitivity::CaseInsensitive))
                return LabelSeparator { offset, separator.length() };
        }
    }
    return {};
}

static URLParts break_web_url_into_parts(URL::URL const& url, StringView url_string)
{
    auto scheme = url_string.substring_view(0, url.scheme().length() + "://"sv.length());
    auto url_without_scheme = url_string.substring_view(scheme.length());

    StringView domain;
    StringView remainder;

    if (auto index = url_without_scheme.find_any_of("/?#"sv); index.has_value()) {
        domain = url_without_scheme.substring_view(0, *index);
        remainder = url_without_scheme.substring_view(*index);
    } else {
        domain = url_without_scheme;
    }

    auto public_suffix = URL::PublicSuffixData::find_matching_public_suffix(domain, URL::PublicSuffixData::IncludeStarRule::No);
    if (!public_suffix.has_value())
        return { scheme, domain, remainder };

    // The public suffix is in its ASCII form, which a domain written in Unicode does not end with.
    auto subdomain = domain;
    auto public_suffix_label_count = public_suffix->bytes_as_string_view().count('.') + 1;
    for (size_t i = 0; i < public_suffix_label_count; ++i) {
        auto separator = last_label_separator(subdomain);
        subdomain = subdomain.substring_view(0, separator.has_value() ? separator->offset : 0);
    }

    auto ends_with_separator = [&] {
        auto separator = last_label_separator(subdomain);
        return separator.has_value() && separator->offset + separator->length == subdomain.length();
    };
    while (ends_with_separator())
        subdomain = subdomain.substring_view(0, last_label_separator(subdomain)->offset);

    if (auto separator = last_label_separator(subdomain); separator.has_value()) {
        subdomain = subdomain.substring_view(0, separator->offset + separator->length);
        domain = domain.substring_view(subdomain.length());
    } else {
        subdomain = {};
    }

    auto scheme_and_subdomain = url_string.substring_view(0, scheme.length() + subdomain.length());
    return { scheme_and_subdomain, domain, remainder };
}

Optional<URLParts> break_url_into_parts(StringView url_string)
{
    auto maybe_url = URL::create_with_url_or_path(url_string);
    if (!maybe_url.has_value())
        return {};
    auto const& url = maybe_url.value();

    auto scheme = url.scheme();
    auto scheme_length = scheme.length();

    if (!url_string.starts_with(scheme))
        return {};

    auto schemeless_url = url_string.substring_view(scheme_length);

    if (schemeless_url.starts_with("://"sv)) {
        if (url.scheme() == "file"sv)
            return break_file_url_into_parts(url, url_string);
        if (url.scheme().is_one_of("http"sv, "https"sv))
            return break_web_url_into_parts(url, url_string);
    } else if (schemeless_url.starts_with(':')) {
        if (url.scheme().is_one_of("about"sv, "data"sv))
            return break_internal_url_into_parts(url, url_string);
    }

    return {};
}

URLType url_type(URL::URL const& url)
{
    if (url.scheme() == "mailto"sv)
        return URLType::Email;
    if (url.scheme() == "tel"sv)
        return URLType::Telephone;
    return URLType::Other;
}

ByteString url_text_to_copy(URL::URL const& url)
{
    auto url_text = url.to_byte_string();

    if (url.scheme() == "mailto"sv)
        return url_text.substring("mailto:"sv.length());
    if (url.scheme() == "tel"sv)
        return url_text.substring("tel:"sv.length());
    return url_text;
}

ByteString image_filename_with_extension(ByteString filename, StringView image_mime_type)
{
    // NB: The type comes from the page's process, so only an image's type may pick an extension here.
    if (!image_mime_type.starts_with("image/"sv))
        return filename;
    auto extension = Core::common_extension_for_mime_type(image_mime_type);
    if (!extension.has_value())
        return filename;

    // A name with an extension we know stays as the server gave it.
    if (Core::guess_mime_type_based_on_filename(filename) != "application/octet-stream"sv)
        return filename;

    if (filename.is_empty())
        filename = "download"sv;
    return ByteString::formatted("{}{}", filename, *extension);
}

// History records web pages and local files only. The browser opens what its history lists, and a javascript: URL would
// run in whatever document opened it, such as about:history. A store holds other URLs only if something other than the
// browser wrote to it, so the queries listing and suggesting entries skip them too.
static bool is_browsable_url(URL::URL const& url)
{
    return url.scheme().is_one_of("http"sv, "https"sv, "file"sv);
}

Optional<String> normalize_url_for_history(URL::URL const& url)
{
    if (url.scheme().is_empty()) {
        dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] Skipping history entry without a scheme: {}", url);
        return {};
    }

    if (!is_browsable_url(url)) {
        dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] Skipping non-browsable history URL: {}", url);
        return {};
    }

    auto normalized_url = url.serialize(URL::ExcludeFragment::Yes);
    if (normalized_url.is_empty()) {
        dbgln_if(WEBVIEW_HISTORY_DEBUG, "[History] Skipping history entry with an empty normalized URL: {}", url);
        return {};
    }

    return normalized_url;
}

URL::URL favicon_page_url(URL::URL url)
{
    if (url.includes_credentials()) {
        url.set_username(""sv);
        url.set_password(""sv);
    }
    return url;
}

Optional<String> favicon_site_key(URL::URL const& url)
{
    if (!url.scheme().is_one_of("http"sv, "https"sv))
        return {};

    auto host = url.serialized_host();
    if (host.starts_with("www."sv))
        host = host.substring_view(4);
    if (host.is_empty())
        return {};

    if (auto port = url.port(); port.has_value())
        return MUST(String::formatted("{}:{}", host, *port));
    return MUST(String::from_utf8(host));
}

bool is_root_favicon(URL::URL const& page_url, URL::URL const& icon_url)
{
    if (icon_url.serialize_path() != "/favicon.ico"sv || icon_url.query().has_value() || icon_url.fragment().has_value())
        return false;

    auto icon_site = favicon_site_key(icon_url);
    return icon_site.has_value() && icon_site == favicon_site_key(page_url);
}

}
