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
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/HTML/Favicon.h>
#include <LibWeb/HTML/HTMLLinkElement.h>
#include <LibWebCommon/ReferrerPolicy/ReferrerPolicy.h>

namespace Web::DOM::RustFFI {

void web_html_link_element_stop_fetch(void* fetch_controller)
{
    static_cast<Fetch::Infrastructure::FetchController*>(fetch_controller)->stop_fetch();
}

bool web_html_link_element_document_has_been_rendered(Node* document)
{
    return as<Document>(*document).has_been_rendered();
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

static void* leak_native_sheet(NonnullRefPtr<CSS::StyleSheetState> sheet)
{
    return const_cast<CSS::Parser::ValueParserFFI::NativeStyleSheet*>(sheet.leak_ref().native_sheet().handle());
}

void* web_html_link_element_create_style_sheet(Node* document, void const* rules, URL::FFI::RustUrl const* rust_location, URL::FFI::RustUrl const* rust_base_url, u8 referrer_policy)
{
    URL::URL location;
    location.set_from_rust(*rust_location);
    URL::URL base_url;
    base_url.set_from_rust(*rust_base_url);

    auto sheet = CSS::StyleSheetState::create(CSS::RustRuleList { static_cast<CSS::Parser::ValueParserFFI::NativeRuleList const*>(rules) }, &as<Document>(*document), {}, location, static_cast<ReferrerPolicy::ReferrerPolicy>(referrer_policy));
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
