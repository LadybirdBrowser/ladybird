/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <AK/StringBuilder.h>
#include <AK/Vector.h>
#include <LibFetch/ContentBlockerRustFFI.h>
#include <LibFetch/Loader/ContentBlocker.h>
#include <LibURL/Parser.h>

namespace Web {

ContentBlocker& ContentBlocker::the()
{
    static ContentBlocker& blocker = *new ContentBlocker;
    return blocker;
}

ContentBlocker::ContentBlocker() = default;

ContentBlocker::~ContentBlocker()
{
    ContentBlocking::FFI::rust_content_blocker_free(m_engine.load());
}

static StringView resource_type_to_adblock_request_type(ContentBlocker::ResourceType type)
{
    switch (type) {
    case ContentBlocker::ResourceType::Document:
        return "document"sv;
    case ContentBlocker::ResourceType::Font:
        return "font"sv;
    case ContentBlocker::ResourceType::Image:
        return "image"sv;
    case ContentBlocker::ResourceType::Media:
        return "media"sv;
    case ContentBlocker::ResourceType::Object:
        return "object"sv;
    case ContentBlocker::ResourceType::Other:
        return "other"sv;
    case ContentBlocker::ResourceType::Ping:
        return "ping"sv;
    case ContentBlocker::ResourceType::Script:
        return "script"sv;
    case ContentBlocker::ResourceType::Stylesheet:
        return "stylesheet"sv;
    case ContentBlocker::ResourceType::Subdocument:
        return "subdocument"sv;
    case ContentBlocker::ResourceType::WebSocket:
        return "websocket"sv;
    case ContentBlocker::ResourceType::XMLHttpRequest:
        return "xmlhttprequest"sv;
    }
    VERIFY_NOT_REACHED();
}

static ByteString serialized_url(URL::URL const& url)
{
    return url.serialize().to_byte_string();
}

static ByteString serialized_url_for_matching(URL::URL const& url)
{
    if (url.scheme() == "file"sv)
        return ByteString::formatted("http://local-file.invalid/{}", serialized_url(url));
    return serialized_url(url);
}

static Utf16String take_rust_utf16_string(ContentBlocking::FFI::ContentBlockerString rust_string)
{
    if (!rust_string.data)
        return {};

    ArmedScopeGuard free_string = [&] {
        ContentBlocking::FFI::rust_content_blocker_free_string(rust_string.data, rust_string.length);
    };

    auto maybe_string = Utf16String::try_from_utf8({ reinterpret_cast<char const*>(rust_string.data), rust_string.length });
    if (maybe_string.is_error())
        return {};
    return maybe_string.release_value();
}

static ErrorOr<String> join_lines(ReadonlySpan<Utf16FlyString> lines)
{
    StringBuilder builder;
    for (auto const& line : lines) {
        builder.append(TRY(line.view().to_utf8()));
        builder.append('\n');
    }
    return builder.to_string();
}

ErrorOr<void> ContentBlocker::set_patterns(ReadonlySpan<String> patterns)
{
    StringBuilder builder;
    for (auto const& pattern : patterns) {
        if (pattern.is_empty())
            continue;
        builder.append(pattern);
        builder.append('\n');
    }

    auto patterns_string = TRY(builder.to_string());
    auto patterns_bytes = patterns_string.bytes_as_string_view().bytes();
    return set_rules_from_bytes(patterns_bytes);
}

ErrorOr<void> ContentBlocker::set_rules_from_bytes(ReadonlyBytes rules_bytes)
{
    return set_compiled_rules(Core::ImmutableBytes::adopt(TRY(compile_rules(rules_bytes))));
}

ErrorOr<ByteBuffer> ContentBlocker::compile_rules(ReadonlyBytes rules_bytes)
{
    // OPTIMIZATION: Building an engine costs the same tokenizing and flatbuffer work whether or not there are any
    //               rules to put in it, and every caller already treats a missing engine as "nothing is blocked".
    //               Empty compiled rules stand for no engine.
    if (rules_bytes.is_empty())
        return ByteBuffer {};

    auto compiled_rules = ContentBlocking::FFI::rust_content_blocker_compile(rules_bytes);
    if (!compiled_rules.data)
        return Error::from_string_literal("Failed to compile content blocker rules");
    ScopeGuard free_compiled_rules = [&] {
        ContentBlocking::FFI::rust_content_blocker_free_string(compiled_rules.data, compiled_rules.length);
    };
    return ByteBuffer::copy(compiled_rules.data, compiled_rules.length);
}

ErrorOr<void> ContentBlocker::set_compiled_rules(Core::ImmutableBytes compiled_rules)
{
    void* engine = nullptr;
    if (!compiled_rules.is_empty()) {
        // The engine keeps the compiled rules alive for as long as it reads them.
        auto* context = new Core::ImmutableBytes(move(compiled_rules));
        auto bytes = context->bytes();
        engine = ContentBlocking::FFI::rust_content_blocker_create(bytes.data(), bytes.size(), context, [](void* context) {
            delete static_cast<Core::ImmutableBytes*>(context);
        });
        if (!engine)
            return Error::from_string_literal("Failed to create content blocker");
    }
    auto has_cosmetic_rules = ContentBlocking::FFI::rust_content_blocker_has_cosmetic_rules(engine);

    MutexLocker locker(m_mutex);
    ContentBlocking::FFI::rust_content_blocker_free(m_engine.exchange(engine));
    m_has_cosmetic_rules = has_cosmetic_rules;
    return {};
}

bool ContentBlocker::is_filtered(URL::URL const& url) const
{
    return is_filtered(url, url, ResourceType::Other);
}

bool ContentBlocker::is_filtered(URL::URL const& url, URL::URL const& source_url, Optional<Fetch::Infrastructure::Request::Destination> const& destination, Optional<Fetch::Infrastructure::Request::InitiatorType> const& initiator_type, Fetch::Infrastructure::Request::Mode mode, StringView method) const
{
    return is_filtered(url, source_url, resource_type_from_fetch_metadata(destination, initiator_type, mode), method);
}

bool ContentBlocker::is_filtered(URL::URL const& url, URL::URL const& source_url, ResourceType resource_type, StringView method) const
{
    return check_request(url, source_url, resource_type, method).blocked;
}

static ByteString take_rust_string(ContentBlocking::FFI::ContentBlockerString string)
{
    if (!string.data)
        return {};
    ByteString result { reinterpret_cast<char const*>(string.data), string.length };
    ContentBlocking::FFI::rust_content_blocker_free_string(string.data, string.length);
    return result;
}

ByteString ContentBlocker::csp_directives(URL::URL const& url, URL::URL const& source_url, ResourceType resource_type, StringView method) const
{
    if (!has_rules() || (resource_type != ResourceType::Document && resource_type != ResourceType::Subdocument))
        return {};

    auto url_string = serialized_url_for_matching(url);
    auto source_url_string = serialized_url_for_matching(source_url_for_matching(source_url));
    auto request_type = resource_type_to_adblock_request_type(resource_type);

    MutexLocker locker(m_mutex);
    return take_rust_string(ContentBlocking::FFI::rust_content_blocker_csp_directives(m_engine.load(), url_string.bytes(), source_url_string.bytes(), request_type.bytes(), method.bytes()));
}

ContentBlocker::Result ContentBlocker::check_request(URL::URL const& url, URL::URL const& source_url, ResourceType resource_type, StringView method) const
{
    if (!has_rules() || url.scheme() == "data"sv)
        return {};

    auto url_string = serialized_url_for_matching(url);
    auto source_url_string = serialized_url_for_matching(source_url_for_matching(source_url));
    auto request_type = resource_type_to_adblock_request_type(resource_type);

    auto result = [&] {
        MutexLocker locker(m_mutex);
        return ContentBlocking::FFI::rust_content_blocker_check(m_engine.load(), url_string.bytes(), source_url_string.bytes(), request_type.bytes(), method.bytes());
    }();

    auto take_url = [](ContentBlocking::FFI::ContentBlockerString string) -> Optional<URL::URL> {
        if (!string.data)
            return {};
        auto parsed = URL::Parser::basic_parse(StringView { reinterpret_cast<char const*>(string.data), string.length });
        ContentBlocking::FFI::rust_content_blocker_free_string(string.data, string.length);
        return parsed;
    };
    return { result.blocked, take_url(result.rewritten_url), take_url(result.redirect) };
}

// Without these attributes, a frame or a script can do more than the page allowed it to do.
static bool is_security_attribute(StringView name)
{
    return name.is_one_of_ignoring_ascii_case("integrity"sv, "sandbox"sv);
}

Vector<ContentBlocker::RemovalRule> ContentBlocker::removal_rules_for_url(URL::URL const& url) const
{
    if (!has_cosmetic_rules())
        return {};

    Vector<RemovalRule> rules;
    auto url_string = serialized_url(url);
    MutexLocker locker(m_mutex);
    ContentBlocking::FFI::rust_content_blocker_removal_rules(m_engine.load(), url_string.bytes(), &rules,
        [](void* context, ReadonlyBytes names, ReadonlyBytes selector, bool attribute, bool complete, bool stay) {
            Vector<Utf16FlyString> tokens;
            for (auto token : StringView { names }.split_view('|')) {
                if (attribute && is_security_attribute(token))
                    continue;
                if (!token.is_empty() && !token.find_any_of(" \t\n\f\r"sv).has_value())
                    tokens.append(Utf16FlyString::from_utf8(token));
            }
            if (!tokens.is_empty())
                static_cast<Vector<RemovalRule>*>(context)->append(RemovalRule { move(tokens), Utf16String::from_utf8(StringView { selector }), attribute, complete, stay });
        });
    return rules;
}

Utf16String ContentBlocker::cosmetic_style_sheet_for_url(URL::URL const& url) const
{
    return cosmetic_style_sheet_for_url(url, {}, {});
}

Utf16String ContentBlocker::cosmetic_style_sheet_for_url(URL::URL const& url, ReadonlySpan<Utf16FlyString> classes, ReadonlySpan<Utf16FlyString> ids) const
{
    if (!has_cosmetic_rules())
        return {};

    auto url_string = serialized_url(url);
    auto classes_string = join_lines(classes);
    if (classes_string.is_error())
        return {};

    auto ids_string = join_lines(ids);
    if (ids_string.is_error())
        return {};

    auto classes_bytes = classes_string.value().bytes_as_string_view();
    auto ids_bytes = ids_string.value().bytes_as_string_view();

    MutexLocker locker(m_mutex);
    auto* engine = m_engine.load();
    if (!engine)
        return {};
    return take_rust_utf16_string(ContentBlocking::FFI::rust_content_blocker_cosmetic_css(
        engine,
        url_string.bytes(),
        classes_bytes.bytes(),
        ids_bytes.bytes()));
}

bool ContentBlocker::has_generic_cosmetic_selectors_for_url(URL::URL const& url, ReadonlySpan<Utf16FlyString> classes, ReadonlySpan<Utf16FlyString> ids) const
{
    if (!has_cosmetic_rules())
        return false;

    auto url_string = serialized_url(url);
    auto classes_string = join_lines(classes);
    if (classes_string.is_error())
        return false;

    auto ids_string = join_lines(ids);
    if (ids_string.is_error())
        return false;

    auto classes_bytes = classes_string.value().bytes_as_string_view();
    auto ids_bytes = ids_string.value().bytes_as_string_view();

    MutexLocker locker(m_mutex);
    auto* engine = m_engine.load();
    if (!engine)
        return false;
    return ContentBlocking::FFI::rust_content_blocker_has_generic_cosmetic_selectors(
        engine,
        url_string.bytes(),
        classes_bytes.bytes(),
        ids_bytes.bytes());
}

ContentBlocker::ResourceType ContentBlocker::resource_type_from_fetch_metadata(Optional<Fetch::Infrastructure::Request::Destination> const& destination, Optional<Fetch::Infrastructure::Request::InitiatorType> const& initiator_type, Fetch::Infrastructure::Request::Mode mode)
{
    using Fetch::Infrastructure::Request;

    if (mode == Request::Mode::WebSocket)
        return ResourceType::WebSocket;

    if (destination.has_value()) {
        switch (*destination) {
        case Request::Destination::Audio:
        case Request::Destination::Track:
        case Request::Destination::Video:
            return ResourceType::Media;
        case Request::Destination::Document:
            return ResourceType::Document;
        case Request::Destination::Embed:
        case Request::Destination::Object:
            return ResourceType::Object;
        case Request::Destination::Font:
            return ResourceType::Font;
        case Request::Destination::Frame:
        case Request::Destination::IFrame:
            return ResourceType::Subdocument;
        case Request::Destination::Image:
            return ResourceType::Image;
        case Request::Destination::AudioWorklet:
        case Request::Destination::PaintWorklet:
        case Request::Destination::Script:
        case Request::Destination::ServiceWorker:
        case Request::Destination::SharedWorker:
        case Request::Destination::Worker:
            return ResourceType::Script;
        case Request::Destination::Style:
            return ResourceType::Stylesheet;
        case Request::Destination::Text:
            return ResourceType::Other;
        case Request::Destination::JSON:
        case Request::Destination::Manifest:
        case Request::Destination::Report:
        case Request::Destination::WebIdentity:
        case Request::Destination::XSLT:
            return ResourceType::Other;
        }
        VERIFY_NOT_REACHED();
    }

    if (initiator_type.has_value()) {
        switch (*initiator_type) {
        case Request::InitiatorType::Audio:
        case Request::InitiatorType::Video:
        case Request::InitiatorType::Track:
            return ResourceType::Media;
        case Request::InitiatorType::Beacon:
        case Request::InitiatorType::Ping:
            return ResourceType::Ping;
        case Request::InitiatorType::Embed:
        case Request::InitiatorType::Object:
            return ResourceType::Object;
        case Request::InitiatorType::Fetch:
        case Request::InitiatorType::XMLHttpRequest:
            return ResourceType::XMLHttpRequest;
        case Request::InitiatorType::Font:
            return ResourceType::Font;
        case Request::InitiatorType::Frame:
        case Request::InitiatorType::IFrame:
            return ResourceType::Subdocument;
        case Request::InitiatorType::Image:
        case Request::InitiatorType::IMG:
            return ResourceType::Image;
        case Request::InitiatorType::Script:
            return ResourceType::Script;
        case Request::InitiatorType::CSS:
            return ResourceType::Stylesheet;
        case Request::InitiatorType::EarlyHint:
        case Request::InitiatorType::Body:
        case Request::InitiatorType::Input:
        case Request::InitiatorType::Link:
        case Request::InitiatorType::Other:
            return ResourceType::Other;
        }
        VERIFY_NOT_REACHED();
    }

    return ResourceType::Other;
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest/ResourceType
StringView ContentBlocker::web_request_type_from_fetch_metadata(Optional<Fetch::Infrastructure::Request::Destination> const& destination, Optional<Fetch::Infrastructure::Request::InitiatorType> const& initiator_type, Fetch::Infrastructure::Request::Mode mode)
{
    using Fetch::Infrastructure::Request;
    // NB: The webRequest API tells apart some types that the content blocker does not.
    if (destination.has_value()) {
        switch (*destination) {
        case Request::Destination::Manifest:
            return "web_manifest"sv;
        case Request::Destination::Report:
            return "csp_report"sv;
        case Request::Destination::XSLT:
            return "xslt"sv;
        default:
            break;
        }
    } else if (initiator_type == Request::InitiatorType::Beacon) {
        return "beacon"sv;
    }

    auto type = resource_type_from_fetch_metadata(destination, initiator_type, mode);
    switch (type) {
    case ResourceType::Document:
        return "main_frame"sv;
    case ResourceType::Subdocument:
        return "sub_frame"sv;
    default:
        // NB: The other types have the names that the content blocker gives them.
        return resource_type_to_adblock_request_type(type);
    }
}

URL::URL ContentBlocker::source_url_for_matching(URL::URL const& source_url)
{
    if (source_url.scheme() != "blob"sv)
        return source_url;

    auto parsed_url = URL::Parser::basic_parse(source_url.serialize_path());
    if (!parsed_url.has_value())
        return source_url;

    return parsed_url.release_value();
}

}
