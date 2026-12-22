/*
 * Copyright (c) 2024-2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/Fetch.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/CSS/StyleValues/URLStyleValue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOMURL/DOMURL.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/HTML/SharedResourceRequest.h>
#include <LibWeb/Loader/ResourceLoader.h>

namespace Web::CSS {

// https://drafts.csswg.org/css-values-4/#style-resource-base-url

struct StyleResourceContext {
    RefPtr<StyleSheetState> sheet;
    Optional<bool> parent_style_sheet_origin_clean;
    ::URL::URL url;
};
static StyleResourceContext style_resource_context(RuleOrDeclaration css_rule_or_declaration)
{
    if (css_rule_or_declaration.style_resource_base_url.has_value()) {
        return {
            nullptr,
            css_rule_or_declaration.parent_style_sheet_origin_clean,
            css_rule_or_declaration.style_resource_base_url.value()
        };
    }

    // 1. Let sheet be null.
    RefPtr<StyleSheetState> sheet;

    // 2. If cssRuleOrDeclaration is a CSS declaration block whose parent CSS rule is not null, set cssRuleOrDeclaration to cssRuleOrDeclaration’s parent CSS rule.
    if (auto* block = css_rule_or_declaration.value.get_pointer<RuleOrDeclaration::StyleDeclaration>()) {
        if (block->parent_rule)
            css_rule_or_declaration.value = RuleOrDeclaration::Rule { block->parent_rule->parent_style_sheet() };
    }

    // 3. If cssRuleOrDeclaration is a CSS rule, set sheet to cssRuleOrDeclaration’s parent style sheet.
    if (auto* rule = css_rule_or_declaration.value.get_pointer<RuleOrDeclaration::Rule>()) {
        if (rule->parent_style_sheet) {
            sheet = rule->parent_style_sheet;
        }
    }

    // 4. If sheet is not null:
    if (sheet) {
        // 1. If sheet’s stylesheet base URL is not null, return sheet’s stylesheet base URL.
        if (auto base_url = sheet->base_url(); base_url.has_value())
            return { sheet, sheet->is_origin_clean(), base_url.value() };

        // 2. If sheet’s location is not null, return sheet’s location.
        if (auto location = sheet->location(); location.has_value())
            return { sheet, sheet->is_origin_clean(), location.value() };
    }

    // 5. Return cssRuleOrDeclaration’s relevant settings object’s API base URL.
    auto api_base_url = css_rule_or_declaration.environment_settings_object->api_base_url();
    if (sheet)
        return { sheet, sheet->is_origin_clean(), api_base_url };
    return { nullptr, {}, api_base_url };
}

::URL::URL style_resource_base_url(RuleOrDeclaration css_rule_or_declaration)
{
    return style_resource_context(css_rule_or_declaration).url;
}

// https://drafts.csswg.org/css-values-4/#resolve-a-style-resource-url
Optional<::URL::URL> resolve_a_style_resource_url(StyleResourceURL const& url_value, RuleOrDeclaration css_rule_or_declaration)
{
    // 1. Let baseURL be the style resource base URL given cssRuleOrDeclaration.
    auto base_url = style_resource_base_url(css_rule_or_declaration);

    // 2. Return the result of the URL parser steps with urlValue’s url and base.
    return url_value.visit(
        [&](::URL::URL const& url) { return DOMURL::parse_from_byte_string(url.to_string(), base_url); },
        [&](CSS::URL const& url) { return DOMURL::parse(url.url(), base_url); });
}

// https://drafts.csswg.org/css-values-4/#fetch-a-style-resource
static RefPtr<Fetch::Infrastructure::Request> fetch_a_style_resource_impl(StyleResourceURL const& url_value, RuleOrDeclaration css_rule_or_declaration, Fetch::Infrastructure::Request::Destination destination, CorsMode cors_mode)
{
    // 1. Let parsedUrl be the result of resolving urlValue given cssRuleOrDeclaration. If that failed, return.
    auto parsed_url = resolve_a_style_resource_url(url_value, css_rule_or_declaration);
    if (!parsed_url.has_value())
        return {};

    // 2. Let settingsObject be cssRuleOrDeclaration’s relevant settings object.
    auto& environment_settings = *css_rule_or_declaration.environment_settings_object;

    // 3. Let req be a new request whose url is parsedUrl, whose destination is destination, mode is corsMode,
    //    origin is environmentSettings’s origin, credentials mode is "same-origin", use-url-credentials flag is set,
    //    client is environmentSettings, and whose referrer is "client".
    auto request = Fetch::Infrastructure::Request::create();
    request->set_url(parsed_url.release_value());
    request->set_destination(destination);
    request->set_mode(cors_mode == CorsMode::Cors ? Fetch::Infrastructure::Request::Mode::CORS : Fetch::Infrastructure::Request::Mode::NoCORS);
    request->set_origin(environment_settings.origin());
    request->set_credentials_mode(Fetch::Infrastructure::Request::CredentialsMode::SameOrigin);
    request->set_use_url_credentials(true);
    request->set_client(environment_settings.address());
    request->set_referrer(Fetch::Infrastructure::Request::Referrer::Client);

    // 4. If corsMode is "no-cors", set req’s credentials mode to "include".
    if (cors_mode == CorsMode::NoCors)
        request->set_credentials_mode(Fetch::Infrastructure::Request::CredentialsMode::Include);

    // INTEROP: Other engines fetch the resources of a style sheet that was itself fetched with the sheet's URL as the
    //          referrer, and with the referrer policy of the response that the sheet was fetched from.
    auto context = style_resource_context(css_rule_or_declaration);
    if (context.sheet) {
        if (auto referrer_policy = context.sheet->fetched_referrer_policy(); referrer_policy.has_value()) {
            request->set_referrer(context.url);
            request->set_referrer_policy(*referrer_policy);
        }
    }

    // 5. Apply any URL request modifier steps that apply to this request.
    if (auto const* css_url = url_value.get_pointer<CSS::URL>())
        apply_request_modifiers_from_url_value(*css_url, request);

    // 6. If req’s mode is "cors", and sheet is not null, then set req’s referrer to the style resource base URL given cssRuleOrDeclaration. [CSSOM]
    // FIXME: Spec issue - sheet is not defined as a variable, we use the sheet determined from 'style resource base URL' instead.
    //        https://github.com/w3c/csswg-drafts/issues/12288
    if (request->mode() == Fetch::Infrastructure::Request::Mode::CORS && (context.sheet || context.parent_style_sheet_origin_clean.has_value()))
        request->set_referrer(context.url);

    // 7. If sheet’s origin-clean flag is set, set req’s initiator type to "css". [CSSOM]
    if (context.sheet || context.parent_style_sheet_origin_clean.has_value()) {
        if (context.parent_style_sheet_origin_clean.value_or(false))
            request->set_initiator_type(Fetch::Infrastructure::Request::InitiatorType::CSS);
    } else {
        // AD-HOC: If the resource is not associated with a stylesheet, we must still set an initiator type in order
        //         for this resource to be observable through a PerformanceObserver. WPT relies on this. Chrome and
        //         Firefox report such a resource, for example one from a style attribute, as initiated by CSS.
        request->set_initiator_type(Fetch::Infrastructure::Request::InitiatorType::CSS);
    }

    // 9. Fetch req, with processresponseconsumebody set to processResponse.
    // NB: Implemented by caller.
    return request;
}

// https://drafts.csswg.org/css-values-4/#fetch-a-style-resource
GC::Ptr<Fetch::Infrastructure::FetchController> fetch_a_style_resource(StyleResourceURL const& url_value, RuleOrDeclaration css_rule_or_declaration, Fetch::Infrastructure::Request::Destination destination, CorsMode cors_mode, GC::Ref<GC::Function<Fetch::Infrastructure::FetchAlgorithms::ProcessResponseConsumeBodyFunction::FunctionType>> process_response)
{
    auto request = fetch_a_style_resource_impl(url_value, css_rule_or_declaration, destination, cors_mode);
    if (!request)
        return {};

    auto& environment_settings = *css_rule_or_declaration.environment_settings_object;

    Fetch::Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { Fetch::Engine::BodyIntent::ConsumeForCallback };
    fetch_algorithms_input.process_response_consume_body = process_response;

    return Fetch::Fetching::fetch(environment_settings, *request, Fetch::Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input)));
}

// https://drafts.csswg.org/css-images-4/#fetch-an-external-image-for-a-stylesheet
GC::Ptr<HTML::SharedResourceRequest> fetch_an_external_image_for_a_stylesheet(StyleResourceURL const& url_value, RuleOrDeclaration declaration, DOM::Document& document)
{
    if (!ResourceLoader::is_initialized())
        return {};

    // To fetch an external image for a stylesheet, given a <url> url and a CSS declaration block declaration, fetch a
    // style resource given url, with ruleOrDeclaration being declaration, destination "image", CORS mode "no-cors",
    // and processResponse being the following steps given response res and null, failure or a byte stream byteStream:
    // If byteStream is a byte stream, load the image from the byte stream.

    // NB: We can't directly call fetch_a_style_resource() because we want to make use of SharedResourceRequest to
    //     deduplicate image requests.

    auto request = fetch_a_style_resource_impl(url_value, declaration, Fetch::Infrastructure::Request::Destination::Image, CorsMode::NoCors);
    if (!request)
        return {};

    auto shared_resource_request = HTML::SharedResourceRequest::get_or_create(document, *request);

    // NB: A stylesheet's image waits for the fetch without callbacks, or adds them only once the fetch has started,
    //     including a fetch that another user already started.
    shared_resource_request->wait_without_callbacks();
    if (shared_resource_request->needs_fetching())
        shared_resource_request->fetch_resource(*request);

    return shared_resource_request;
}

// NB: The image's request keeps the modifiers and the referrer context of its style sheet, but takes the URL it resolved
//     to, which the CSS image resources of the document key it by.
extern "C" HTML::SharedResourceRequest* web_css_fetch_style_image(DOM::Document&, StyleValueFFI::StyleValueData const&, u8 const* url, size_t url_length);
extern "C" HTML::SharedResourceRequest* web_css_fetch_style_image(DOM::Document& document, StyleValueFFI::StyleValueData const& image, u8 const* url, size_t url_length)
{
    auto const& data = *image.image._0;
    auto original_url = url_from_rust_data(data.url, data.url_type, data.url_modifiers);
    URL request_url { MUST(String::from_utf8({ url, url_length })), original_url.type(), original_url.request_url_modifiers() };
    RuleOrDeclaration rule_or_declaration {
        .environment_settings_object = document.relevant_settings_object(),
        .value = RuleOrDeclaration::Rule {},
        .style_resource_base_url = data.resource_context.has_base_url ? DOMURL::parse(url_text_from_rust_data(data.resource_context.base_url)) : OptionalNone {},
        .parent_style_sheet_origin_clean = data.resource_context.has_parent_style_sheet_origin_clean ? Optional<bool> { data.resource_context.parent_style_sheet_origin_clean } : OptionalNone {},
    };
    // NB: This can only fail if the URL is invalid or ResourceLoader is not initialized, neither of which should be the
    //     case here.
    auto request = fetch_an_external_image_for_a_stylesheet(request_url, rule_or_declaration, document);
    VERIFY(request);
    return request.ptr();
}

// Declared in Bindings/Rust/src/css/font_loader.rs and font_computer.rs.
extern "C" {
Fetch::Infrastructure::FetchController* web_css_fetch_font(HTML::EnvironmentSettingsObject&, StyleSheetState const*, StyleValueFFI::StyleValueData const& source, GC::Cell& steps);
u8 web_css_sheet_fetched_referrer_policy(StyleSheetState const&);
}

Fetch::Infrastructure::FetchController* web_css_fetch_font(HTML::EnvironmentSettingsObject& environment, StyleSheetState const* sheet, StyleValueFFI::StyleValueData const& source, GC::Cell& steps)
{
    auto const& font_source = *source.font_source._0;
    RuleOrDeclaration rule_or_declaration {
        .environment_settings_object = environment,
        .value = RuleOrDeclaration::Rule { const_cast<StyleSheetState*>(sheet) },
        .style_resource_base_url = {},
        .parent_style_sheet_origin_clean = {},
    };
    return fetch_a_style_resource(url_from_rust_data(font_source.url, font_source.url_type, font_source.url_modifiers), rule_or_declaration, Fetch::Infrastructure::Request::Destination::Font, CorsMode::Cors, Fetch::Fetching::create_process_response_consume_body(steps)).ptr();
}

u8 web_css_sheet_fetched_referrer_policy(StyleSheetState const& sheet)
{
    return to_underlying(sheet.fetched_referrer_policy().value_or(ReferrerPolicy::ReferrerPolicy::EmptyString));
}

// https://drafts.csswg.org/css-values-5/#apply-request-modifiers-from-url-value
void apply_request_modifiers_from_url_value(URL const& url, NonnullRefPtr<Fetch::Infrastructure::Request> request)
{
    // To apply request modifiers from URL value given a request req and a <url> url, call the URL request modifier
    // steps for url’s <request-url-modifier>s in sequence given req.
    for (auto const& request_url_modifier : url.request_url_modifiers())
        request_url_modifier.modify_request(request);
}

}
