/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2021, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2023, Srikavin Ramkumar <me@srikavin.me>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/Promise.h>
#include <LibGC/Weak.h>
#include <LibURL/URL.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/Parser/RustSyntaxParsing.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/HTML/Favicon.h>
#include <LibWeb/HTML/HTMLLinkElement.h>
#include <LibWebCommon/ReferrerPolicy/ReferrerPolicy.h>

// Defined in Bindings/Rust/src/html/html_link_element.rs.
extern "C" void web_rust_html_link_element_run_linked_resource_steps(Web::DOM::Node*, Web::DOM::RustFFI::LinkedResourceSteps const*);

namespace Web::DOM::RustFFI {

void web_html_link_element_run_linked_resource_steps(Node* link, LinkedResourceSteps const* steps)
{
    web_rust_html_link_element_run_linked_resource_steps(link, steps);
}

void web_html_link_element_stop_fetch(void* fetch_controller)
{
    static_cast<Fetch::Infrastructure::FetchController*>(fetch_controller)->stop_fetch();
}

bool web_html_link_element_document_has_been_rendered(Node* document)
{
    return as<Document>(*document).has_been_rendered();
}

void web_html_link_element_hold_first_rendering(Node* link)
{
    link->document().add_render_blocking_element(as<Element>(*link));
}

void web_html_link_element_decode_icon(Node* node, ReadonlyBytes bytes, URL::FFI::RustUrl const* rust_icon_url, URL::FFI::RustUrl const* rust_response_url, ReadonlyBytes mime_type, u64 fetch_generation)
{
    auto& link = as<HTML::HTMLLinkElement>(*node);
    URL::URL icon_url;
    icon_url.set_from_rust(*rust_icon_url);
    URL::URL response_url;
    response_url.set_from_rust(*rust_response_url);

    auto icon_decoded = [fetch_generation](HTML::HTMLLinkElement& link, GC::Ptr<HTML::Favicon> favicon) {
        if (rust_html_link_element_icon_decoded(&link, favicon.ptr(), fetch_generation))
            link.document().update_favicon(HTML::FaviconChangeCause::Page);
    };
    HTML::Favicon::decode(bytes, move(icon_url), response_url, MimeSniff::MimeType::parse(StringView { mime_type }), link.document())
        ->when_resolved(GC::weak_callback(link, [icon_decoded](HTML::HTMLLinkElement& link, GC::Root<HTML::Favicon>& favicon) {
            icon_decoded(link, favicon.ptr());
        }))
        .when_rejected(GC::weak_callback(link, [icon_decoded](HTML::HTMLLinkElement& link, Error&) {
            icon_decoded(link, nullptr);
        }));
}

namespace {

class OwnedParsedStyleSheetSteps {
    AK_MAKE_NONCOPYABLE(OwnedParsedStyleSheetSteps);

public:
    explicit OwnedParsedStyleSheetSteps(void* steps)
        : m_steps(steps)
    {
    }

    OwnedParsedStyleSheetSteps(OwnedParsedStyleSheetSteps&& other)
        : m_steps(exchange(other.m_steps, nullptr))
    {
    }

    ~OwnedParsedStyleSheetSteps()
    {
        if (m_steps)
            rust_html_link_element_drop_parsed_style_sheet_steps(m_steps);
    }

    void* leak() { return exchange(m_steps, nullptr); }

private:
    void* m_steps { nullptr };
};

}

bool web_html_link_element_parse_style_sheet(Node* link, ReadonlyBytes bytes, ReadonlyBytes environment_encoding, ReadonlyBytes mime_type_charset, void* raw_steps)
{
    OwnedParsedStyleSheetSteps steps { raw_steps };
    auto encoding_or_none = [](ReadonlyBytes encoding) {
        return encoding.is_empty() ? Optional<StringView> {} : StringView { encoding };
    };
    auto source = css_decode_bytes(encoding_or_none(environment_encoding), encoding_or_none(mime_type_charset), bytes);
    if (source.is_error())
        return false;

    auto& document = link->document();
    CSS::Parser::Parser::parse_stylesheet_off_thread(CSS::Parser::ParsingParams { document }, source.release_value(),
        [link = GC::make_root(*link), document = GC::make_root(document), steps = move(steps)](CSS::Parser::RustStyleSheetParse parse) mutable {
            rust_html_link_element_style_sheet_parsed(link.ptr(), document.ptr(), parse.leak_handle(), steps.leak());
        });
    return true;
}

static void* leak_native_sheet(NonnullRefPtr<CSS::StyleSheetState> sheet)
{
    return const_cast<CSS::Parser::ValueParserFFI::NativeStyleSheet*>(sheet.leak_ref().native_sheet().handle());
}

void* web_html_link_element_create_style_sheet(Node* document, void const* parse, URL::FFI::RustUrl const* rust_location, URL::FFI::RustUrl const* rust_base_url, u8 referrer_policy)
{
    CSS::Parser::RustStyleSheetParse parsed { static_cast<CSS::Parser::ValueParserFFI::ParsedStyleSheet const*>(parse) };
    URL::URL location;
    location.set_from_rust(*rust_location);
    URL::URL base_url;
    base_url.set_from_rust(*rust_base_url);

    auto sheet = CSS::StyleSheetState::create(parsed.native_rules(), &as<Document>(*document), {}, location, static_cast<ReferrerPolicy::ReferrerPolicy>(referrer_policy));
    if (base_url != location)
        sheet->set_base_url(move(base_url));
    return leak_native_sheet(move(sheet));
}

void* web_html_link_element_create_empty_style_sheet(Node* document, URL::FFI::RustUrl const* rust_location)
{
    Optional<URL::URL> location;
    if (rust_location) {
        location = URL::URL {};
        location->set_from_rust(*rust_location);
    }
    return leak_native_sheet(parse_css_stylesheet(CSS::Parser::ParsingParams { as<Document>(*document) }, u""sv, move(location)));
}

}
