/*
 * Copyright (c) 2025, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <LibFetch/Loader/ContentBlocker.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibURL/URL.h>

namespace Web {

static ContentBlocker& make_blocker(Vector<String> rules)
{
    auto& blocker = ContentBlocker::the();
    MUST(blocker.set_patterns(rules));
    return blocker;
}

static URL::URL url(StringView string)
{
    auto result = URL::Parser::basic_parse(string);
    EXPECT(result.has_value());
    return result.release_value();
}

TEST_CASE(empty_pattern_list)
{
    auto& blocker = make_blocker({});

    EXPECT(!blocker.is_filtered(url("https://anything.com"sv)));
    EXPECT(!blocker.is_filtered(url("data:text/plain,hi"sv)));
}

TEST_CASE(basic_blocking)
{
    Vector<String> rules = {
        "||ads.example.com^"_string,
        "/banner.js"_string,
    };

    auto& blocker = make_blocker(move(rules));
    auto source_url = url("https://example.com/"sv);

    EXPECT(blocker.is_filtered(url("https://ads.example.com/script.js"sv), source_url, ContentBlocker::ResourceType::Script));
    EXPECT(blocker.is_filtered(url("https://static.example.com/banner.js"sv), source_url, ContentBlocker::ResourceType::Script));
    EXPECT(!blocker.is_filtered(url("https://example.com/page.html"sv), source_url, ContentBlocker::ResourceType::Document));
}

TEST_CASE(data_urls_exempt)
{
    Vector<String> rules = {
        { "data:"_string },
        { "||evil.com^"_string }
    };

    auto& blocker = make_blocker(move(rules));
    auto source_url = url("https://example.com/"sv);

    EXPECT(!blocker.is_filtered(url("data:text/plain,hello"sv)));
    EXPECT(!blocker.is_filtered(url("data:image/png;base64,abc123"sv)));
    EXPECT(blocker.is_filtered(url("https://evil.com/script.js"sv), source_url, ContentBlocker::ResourceType::Script));
}

TEST_CASE(sources_without_a_host_are_third_party)
{
    Vector<String> rules = {
        "/any.png"_string,
        "/third-party.png$third-party"_string,
        "/first-party.png$~third-party"_string,
        "/domain.png$domain=example.com"_string,
    };

    auto& blocker = make_blocker(move(rules));

    for (auto source : { "data:text/html,hello"sv, "about:blank"sv, "about:srcdoc"sv, "blob:null/2b5b7c1e-3d0f-4c3a-9d5e-0a1b2c3d4e5f"sv }) {
        auto source_url = url(source);
        EXPECT(blocker.is_filtered(url("https://example.com/any.png"sv), source_url, ContentBlocker::ResourceType::Image));
        EXPECT(blocker.is_filtered(url("https://example.com/third-party.png"sv), source_url, ContentBlocker::ResourceType::Image));
        EXPECT(!blocker.is_filtered(url("https://example.com/first-party.png"sv), source_url, ContentBlocker::ResourceType::Image));
        EXPECT(!blocker.is_filtered(url("https://example.com/domain.png"sv), source_url, ContentBlocker::ResourceType::Image));
    }
}

TEST_CASE(invalid_filter_bytes_keep_previous_rules)
{
    Vector<String> rules = {
        { "||ads.example.com^"_string },
    };

    auto& blocker = make_blocker(move(rules));
    auto source_url = url("https://example.com/"sv);

    EXPECT(blocker.is_filtered(url("https://ads.example.com/script.js"sv), source_url, ContentBlocker::ResourceType::Script));

    Array<u8, 1> invalid_utf8 { 0xff };
    auto result = blocker.set_rules_from_bytes(invalid_utf8.span());
    EXPECT(result.is_error());

    EXPECT(blocker.is_filtered(url("https://ads.example.com/script.js"sv), source_url, ContentBlocker::ResourceType::Script));
}

TEST_CASE(empty_rules_clear_previous_rules)
{
    Vector<String> rules = {
        { "||ads.example.com^"_string },
    };

    auto& blocker = make_blocker(move(rules));
    auto source_url = url("https://example.com/"sv);

    EXPECT(blocker.has_rules());
    EXPECT(blocker.is_filtered(url("https://ads.example.com/script.js"sv), source_url, ContentBlocker::ResourceType::Script));

    MUST(blocker.set_rules_from_bytes({}));

    EXPECT(!blocker.has_rules());
    EXPECT(!blocker.is_filtered(url("https://ads.example.com/script.js"sv), source_url, ContentBlocker::ResourceType::Script));
}

TEST_CASE(fetch_metadata_maps_to_resource_type)
{
    using Request = Fetch::Infrastructure::Request;
    using ResourceType = ContentBlocker::ResourceType;

    auto resource_type = [](Optional<Request::Destination> destination, Optional<Request::InitiatorType> initiator_type, Request::Mode mode = Request::Mode::NoCORS) {
        return ContentBlocker::resource_type_from_fetch_metadata(destination, initiator_type, mode);
    };

    EXPECT(resource_type(Request::Destination::Document, {}) == ResourceType::Document);
    EXPECT(resource_type(Request::Destination::Font, Request::InitiatorType::CSS) == ResourceType::Font);
    EXPECT(resource_type(Request::Destination::Image, Request::InitiatorType::CSS) == ResourceType::Image);
    EXPECT(resource_type(Request::Destination::Style, {}) == ResourceType::Stylesheet);
    EXPECT(resource_type(Request::Destination::IFrame, {}) == ResourceType::Subdocument);
    EXPECT(resource_type({}, Request::InitiatorType::Fetch) == ResourceType::XMLHttpRequest);
    EXPECT(resource_type({}, Request::InitiatorType::Ping) == ResourceType::Ping);
    EXPECT(resource_type({}, {}, Request::Mode::WebSocket) == ResourceType::WebSocket);
}

TEST_CASE(resource_type_options)
{
    using Request = Fetch::Infrastructure::Request;

    Vector<String> rules = {
        { "||example.com/ad^$image"_string },
        { "||example.com/font^$font"_string },
        { "||example.com/document^$document"_string },
        { "||example.com/fetch^$xmlhttprequest"_string },
    };

    auto& blocker = make_blocker(move(rules));
    auto source_url = url("https://example.com/"sv);

    EXPECT(blocker.is_filtered(url("https://example.com/ad"sv), source_url, ContentBlocker::ResourceType::Image));
    EXPECT(!blocker.is_filtered(url("https://example.com/ad"sv), source_url, ContentBlocker::ResourceType::Script));
    EXPECT(blocker.is_filtered(
        url("https://example.com/ad"sv),
        source_url,
        Request::Destination::Image,
        Request::InitiatorType::CSS,
        Request::Mode::NoCORS));
    EXPECT(blocker.is_filtered(
        url("https://example.com/font"sv),
        source_url,
        Request::Destination::Font,
        Request::InitiatorType::CSS,
        Request::Mode::NoCORS));
    EXPECT(blocker.is_filtered(
        url("https://example.com/document"sv),
        source_url,
        Request::Destination::Document,
        Optional<Request::InitiatorType> {},
        Request::Mode::Navigate));
    EXPECT(blocker.is_filtered(
        url("https://example.com/fetch"sv),
        source_url,
        Optional<Request::Destination> {},
        Request::InitiatorType::Fetch,
        Request::Mode::CORS));
}

TEST_CASE(file_scheme_fallback)
{
    Vector<String> rules = {
        { "secret"_string },
    };

    auto& blocker = make_blocker(move(rules));

    EXPECT(blocker.is_filtered(url("file:///home/user/secret.txt"sv)));
    EXPECT(!blocker.is_filtered(url("file:///home/user/public.txt"sv)));
}

TEST_CASE(third_party_option)
{
    Vector<String> rules = {
        { "||tracker.example^$third-party"_string },
    };

    auto& blocker = make_blocker(move(rules));

    EXPECT(blocker.is_filtered(url("https://tracker.example/pixel.gif"sv), url("https://site.example/"sv), ContentBlocker::ResourceType::Image));
    EXPECT(!blocker.is_filtered(url("https://tracker.example/pixel.gif"sv), url("https://www.tracker.example/"sv), ContentBlocker::ResourceType::Image));
}

TEST_CASE(blob_source_url_uses_embedded_url)
{
    Vector<String> rules = {
        { "||tracker.example/third-party.gif$third-party"_string },
        { "||tracker.example/first-party.gif$first-party"_string },
        { "||ads.example/domain.js$domain=www.tracker.example"_string },
    };

    auto& blocker = make_blocker(move(rules));
    auto same_site_blob_source = url("blob:https://www.tracker.example/4dd3d7ea-8bd7-4fe0-a121-79c18e2be4b2"sv);
    auto cross_site_blob_source = url("blob:https://site.example/4dd3d7ea-8bd7-4fe0-a121-79c18e2be4b2"sv);

    EXPECT(!blocker.is_filtered(url("https://tracker.example/third-party.gif"sv), same_site_blob_source, ContentBlocker::ResourceType::Image));
    EXPECT(blocker.is_filtered(url("https://tracker.example/first-party.gif"sv), same_site_blob_source, ContentBlocker::ResourceType::Image));
    EXPECT(blocker.is_filtered(url("https://tracker.example/third-party.gif"sv), cross_site_blob_source, ContentBlocker::ResourceType::Image));
    EXPECT(!blocker.is_filtered(url("https://tracker.example/first-party.gif"sv), cross_site_blob_source, ContentBlocker::ResourceType::Image));
    EXPECT(blocker.is_filtered(url("https://ads.example/domain.js"sv), same_site_blob_source, ContentBlocker::ResourceType::Script));
    EXPECT(!blocker.is_filtered(url("https://ads.example/domain.js"sv), cross_site_blob_source, ContentBlocker::ResourceType::Script));
}

TEST_CASE(document_navigation_is_first_party_to_itself)
{
    Vector<String> rules = {
        { "||localhost^$third-party,document"_string },
    };

    auto& blocker = make_blocker(move(rules));
    auto target_url = url("http://localhost:1234/content-blocker-target"sv);

    EXPECT(blocker.is_filtered(target_url, url("https://source.example/"sv), ContentBlocker::ResourceType::Document));
    EXPECT(!blocker.is_filtered(target_url, target_url, ContentBlocker::ResourceType::Document));
}

TEST_CASE(exception_rules)
{
    Vector<String> rules = {
        { "||ads.example.com^"_string },
        { "@@||ads.example.com/allowed.js"_string },
    };

    auto& blocker = make_blocker(move(rules));
    auto source_url = url("https://example.com/"sv);

    EXPECT(blocker.is_filtered(url("https://ads.example.com/blocked.js"sv), source_url, ContentBlocker::ResourceType::Script));
    EXPECT(!blocker.is_filtered(url("https://ads.example.com/allowed.js"sv), source_url, ContentBlocker::ResourceType::Script));
}

TEST_CASE(document_content_security_policies)
{
    using Type = ContentBlocker::ResourceType;
    auto& blocker = make_blocker({
        "||community.ipinfo.io^$csp=worker-src 'none'"_string,
        "||community.ipinfo.io^$csp=script-src 'none'"_string,
        "@@||community.ipinfo.io/allow-script$csp=script-src 'none'"_string,
        "@@*$csp,domain=activistpost.com"_string,
    });
    auto target = url("https://community.ipinfo.io/"sv);
    auto policies = blocker.csp_directives(target, target, Type::Document, "GET"sv);
    EXPECT(policies.contains("worker-src 'none'"sv));
    EXPECT(policies.contains("script-src 'none'"sv));
    EXPECT_EQ(blocker.csp_directives(url("https://community.ipinfo.io/allow-script"sv), target, Type::Subdocument, "GET"sv), "worker-src 'none'"sv);
    EXPECT(blocker.csp_directives(target, url("https://activistpost.com/"sv), Type::Subdocument, "GET"sv).is_empty());
    EXPECT(blocker.csp_directives(target, target, Type::Script, "GET"sv).is_empty());
}

TEST_CASE(content_security_policies_cannot_have_reports_sent)
{
    using Type = ContentBlocker::ResourceType;
    auto& blocker = make_blocker({
        "||example.com^$csp=worker-src 'none'"_string,
        "||example.com^$csp=report-uri https://example.org/"_string,
        "||example.com^$csp=img-src 'none'; Report-URI https://example.org/"_string,
        "||example.com^$csp=script-src 'none';report-to group"_string,
        "||ads.example.com^"_string,
    });
    auto target = url("https://example.com/"sv);
    EXPECT_EQ(blocker.csp_directives(target, target, Type::Document, "GET"sv), "worker-src 'none'"sv);
    EXPECT(blocker.is_filtered(url("https://ads.example.com/"sv), target, Type::Script));
}

TEST_CASE(cosmetic_style_sheet)
{
    Vector<String> rules = {
        { "example.com##.ad-banner"_string },
        { "example.com###sponsor"_string },
        { "example.com##.styled-sponsor:style(visibility: hidden)"_string },
        { "##.generic-ad"_string },
        { "###generic-sponsor"_string },
    };

    auto& blocker = make_blocker(move(rules));
    Vector<Utf16FlyString> classes = { "generic-ad"_utf16_fly_string };
    Vector<Utf16FlyString> ids = { "generic-sponsor"_utf16_fly_string };

    auto style_sheet = blocker.cosmetic_style_sheet_for_url(url("https://example.com/"sv), classes, ids);

    EXPECT(style_sheet.contains(".ad-banner { display: none !important; }"sv));
    EXPECT(style_sheet.contains("#sponsor { display: none !important; }"sv));
    EXPECT(style_sheet.contains(".styled-sponsor { visibility: hidden; }"sv));
    EXPECT(style_sheet.contains(".generic-ad { display: none !important; }"sv));
    EXPECT(style_sheet.contains("#generic-sponsor { display: none !important; }"sv));
}

TEST_CASE(generic_cosmetic_selector_lists_match_later_selectors)
{
    Vector<String> rules = {
        { "##.first-ad-class, .second-ad-class"_string },
        { "##.first-ad-id, #second-ad-id"_string },
        { "##.class-keyed-arm, [data-ad]"_string },
        { "##.class-keyed-arm, div.sponsor"_string },
    };

    auto& blocker = make_blocker(move(rules));
    Vector<Utf16FlyString> classes = { "second-ad-class"_utf16_fly_string };
    Vector<Utf16FlyString> ids = { "second-ad-id"_utf16_fly_string };
    Vector<Utf16FlyString> no_classes;
    Vector<Utf16FlyString> no_ids;

    auto style_sheet = blocker.cosmetic_style_sheet_for_url(url("https://example.com/"sv), classes, ids);
    auto style_sheet_without_class_or_id_hints = blocker.cosmetic_style_sheet_for_url(url("https://example.com/"sv), no_classes, no_ids);

    EXPECT(style_sheet.contains(".first-ad-class, .second-ad-class { display: none !important; }"sv));
    EXPECT(style_sheet.contains(".first-ad-id, #second-ad-id { display: none !important; }"sv));
    EXPECT(style_sheet_without_class_or_id_hints.contains(".class-keyed-arm, [data-ad] { display: none !important; }"sv));
    EXPECT(style_sheet_without_class_or_id_hints.contains(".class-keyed-arm, div.sponsor { display: none !important; }"sv));
}

TEST_CASE(quote_text_filter_arguments)
{
    auto& blocker = make_blocker({
        R"(example.com#?#.card:has(p:has-text(/[)/]\d+/i)):not(:has-text( Ad )))"_string,
        R"css(example.com##[title=":has-text(x)"]:has-text("a)b"))css"_string,
        "example.com#?#.except:has-text(Ad)"_string,
        "example.com#@?# .except:has-text(Ad) "_string,
        "##.generic:has-text(Ad)"_string,
        "##.generic:HAS-TEXT(Ad)"_string,
        "~example.org##.negative:has-text(Ad)"_string,
        "example.com#?#.action:has(p:has-text(Ad)):style(color: red)"_string,
        "example.com#?#.action:has-text(Ad):remove()"_string,
        "example.com#?#.words:has-text(:style(test))"_string,
        R"(example.com#?#.\31:has-text(Ad))"_string,
        R"(example.com#?#.\31  :has-text(Ad))"_string,
        R"(example.com#?#.\31  > :has-text(Ad))"_string,
        R"(example.com#?#.\\31 :has-text(Ad))"_string,
        "example.com#?#.plain:has-text(Ad).tag\u00a0"_string,
        "example.com#?#.escaped:has-text(Ad).tag\\\u00a0"_string,
        "sub.example.com#@?#.words:has-text(:style(test))"_string,
        "example.com#?#.invalid:has-text(Ad"_string,
        "example.com##.next"_string,
    });
    Vector<Utf16FlyString> classes = { "generic"_utf16_fly_string };
    auto sheet = blocker.cosmetic_style_sheet_for_url(url("https://example.com/"sv), classes, {});
    EXPECT(sheet.contains(R"css(.card:has(p:has-text("/[)/]\\d+/i")):not(:has-text(" Ad ")))css"sv));
    EXPECT(sheet.contains(R"css([title=":has-text(x)"]:has-text("\"a)b\""))css"sv));
    EXPECT(!sheet.contains(".except"sv));
    EXPECT(!sheet.contains(".generic"sv));
    EXPECT(!sheet.contains(".invalid"sv));
    EXPECT(!sheet.contains(".negative"sv));
    EXPECT(!sheet.contains(".action"sv));
    EXPECT(sheet.contains(R"css(.words:has-text("\3a style(test)"))css"sv));
    EXPECT(sheet.contains(R"css(.\31:has-text("Ad"))css"sv));
    EXPECT(sheet.contains(R"css(.\31  :has-text("Ad"))css"sv));
    EXPECT(sheet.contains(R"css(.\31  > :has-text("Ad"))css"sv));
    EXPECT(sheet.contains(R"css(.\\31 :has-text("Ad"))css"sv));
    EXPECT(sheet.contains(R"css(.plain:has-text("Ad").tag\a0)css"sv));
    EXPECT(sheet.contains(R"css(.escaped:has-text("Ad").tag\a0)css"sv));
    EXPECT(!blocker.cosmetic_style_sheet_for_url(url("https://sub.example.com/"sv), {}, {}).contains(".words"sv));
    EXPECT(blocker.cosmetic_style_sheet_for_url(url("https://example.org/"sv), {}, {}).is_empty());
    EXPECT(sheet.contains(".next"sv));
}

TEST_CASE(remove_class_rules)
{
    auto& blocker = make_blocker({
        "example.com##+js(rc, lock|pin, body, complete stay)"_string,
        "news.example.com#@#+js(rc, lock|pin, body, complete stay)"_string,
        "example.com##+js(unknown, other)"_string,
        "example.com##+js(remove-class, , body)"_string,
    });
    EXPECT(blocker.has_cosmetic_rules());
    auto rules = blocker.removal_rules_for_url(url("https://example.com/"sv));
    EXPECT_EQ(rules.size(), 1u);
    if (rules.size() == 1) {
        EXPECT_EQ(rules[0].names.size(), 2u);
        EXPECT_EQ(rules[0].selector, "body"_utf16);
        EXPECT(rules[0].complete);
        EXPECT(rules[0].stay);
    }
    EXPECT(blocker.removal_rules_for_url(url("https://news.example.com/"sv)).is_empty());
    EXPECT(blocker.removal_rules_for_url(url("https://example.org/"sv)).is_empty());
}

TEST_CASE(remove_attr_rules_keep_security_attributes)
{
    auto& blocker = make_blocker({
        "example.com##+js(ra, sandbox|Integrity|onclick, iframe)"_string,
        "example.com##+js(ra, sandbox, iframe, stay)"_string,
        "example.com##iframe:remove-attr(sandbox)"_string,
    });
    auto rules = blocker.removal_rules_for_url(url("https://example.com/"sv));
    EXPECT_EQ(rules.size(), 1u);
    if (rules.size() == 1) {
        EXPECT_EQ(rules[0].names.size(), 1u);
        EXPECT_EQ(rules[0].names[0], "onclick"_utf16_fly_string);
    }
}

TEST_CASE(cosmetic_rule_detection)
{
    auto& blocker_without_cosmetics = make_blocker({ "||example.com/ad^"_string });
    EXPECT(!blocker_without_cosmetics.has_cosmetic_rules());
    EXPECT(blocker_without_cosmetics.cosmetic_style_sheet_for_url(url("https://example.com/"sv), {}, {}).is_empty());

    auto& blocker_with_cosmetics = make_blocker({ "example.com##.ad-banner"_string });
    EXPECT(blocker_with_cosmetics.has_cosmetic_rules());
}

}
