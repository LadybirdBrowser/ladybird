/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/GenericLexer.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/StringBuilder.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/Loader/SiteCompatibility.h>

namespace Web {

// Only a site's own serialization is accepted, such as "https://example.com", so a rule can't name a subdomain, port or
// path that matching would ignore.
static ErrorOr<URL::Site> parse_site(StringView serialized_site)
{
    auto url = URL::Parser::basic_parse(serialized_site);
    if (!url.has_value())
        return Error::from_string_literal("Site-compatibility rule sites must be URLs");

    auto origin = url->origin();
    if (origin.is_opaque())
        return Error::from_string_literal("Site-compatibility rule sites must not be opaque");

    auto site = URL::Site::obtain(origin);
    if (site.serialize() != serialized_site)
        return Error::from_string_literal("Site-compatibility rule sites must be serialized sites, such as https://example.com");
    return site;
}

static ErrorOr<Vector<UserAgentTransformation>> parse_user_agent_transformations(JsonObject const& object)
{
    if (!object.has("user_agent"sv))
        return Vector<UserAgentTransformation> {};

    // A present key must hold a non-empty array: JsonObject::get_array() alone can't tell a missing key from a value
    // of the wrong type, and a rule with a broken half must fail, not run with the half that parsed.
    auto transformations = object.get_array("user_agent"sv);
    if (!transformations.has_value() || transformations->is_empty())
        return Error::from_string_literal("Site-compatibility rule 'user_agent' must be a non-empty array");

    Vector<UserAgentTransformation> result;
    TRY(result.try_ensure_capacity(transformations->size()));
    for (size_t i = 0; i < transformations->size(); ++i) {
        auto const& transformation = transformations->at(i);
        if (!transformation.is_string())
            return Error::from_string_literal("User-Agent transformations must be strings");
        if (transformation.as_string() == "hide_Ladybird"sv)
            TRY(result.try_append(UserAgentTransformation::HideLadybird));
        else if (transformation.as_string() == "hide_Chromium"sv)
            TRY(result.try_append(UserAgentTransformation::HideChromium));
        else
            return Error::from_string_literal("Unknown User-Agent transformation");
    }
    return result;
}

static ErrorOr<Vector<String>> parse_string_array(JsonObject const& object, StringView key)
{
    if (!object.has(key))
        return Vector<String> {};

    auto entries = object.get_array(key);
    if (!entries.has_value() || entries->is_empty())
        return Error::from_string_literal("Site-compatibility rule must specify a non-empty array of strings");

    Vector<String> result;
    TRY(result.try_ensure_capacity(entries->size()));
    for (auto const& entry : entries->values()) {
        if (!entry.is_string() || entry.as_string().is_empty())
            return Error::from_string_literal("Site-compatibility array entries must be non-empty strings");
        TRY(result.try_append(entry.as_string()));
    }
    return result;
}

ErrorOr<SiteCompatibilityRule> SiteCompatibilityRule::from_json(JsonValue const& value)
{
    if (!value.is_object())
        return Error::from_string_literal("Site-compatibility rule must be a JSON object");

    auto const& object = value.as_object();
    auto transformations = TRY(parse_user_agent_transformations(object));
    // The names are the ones the IDL bindings gate behind [Experimental]: an interface name for a constructor the global
    // would otherwise hide, or Interface.member for an attribute or operation. A name nothing gates simply never matches.
    auto exposed_interfaces = TRY(parse_string_array(object, "expose_experimental_interfaces"sv));
    auto hide_selectors = TRY(parse_string_array(object, "hide_selectors"sv));
    auto max_chromium_major_version = object.get_u32("max_chromium_major_version"sv);
    if (object.has("max_chromium_major_version"sv) && max_chromium_major_version.value_or(0) == 0)
        return Error::from_string_literal("Maximum Chromium major version must be a positive integer");
    if (transformations.is_empty() && exposed_interfaces.is_empty() && !max_chromium_major_version.has_value() && hide_selectors.is_empty())
        return Error::from_string_literal("Site-compatibility rule must specify a compatibility action");

    bool match_origins = object.has("origins"sv);
    if (match_origins == object.has("sites"sv))
        return Error::from_string_literal("Site-compatibility rule must specify either 'sites' or 'origins'");

    auto targets = object.get_array(match_origins ? "origins"sv : "sites"sv);
    if (!targets.has_value() || targets->is_empty())
        return Error::from_string_literal("Site-compatibility rule must have at least one match target");

    SiteCompatibilityRule rule { {}, move(transformations), move(exposed_interfaces) };
    rule.m_max_chromium_major_version = max_chromium_major_version;
    rule.m_hide_selectors = move(hide_selectors);
    for (auto const& target : targets->values()) {
        if (!target.is_string())
            return Error::from_string_literal("Site-compatibility rule match targets must be strings");
        if (!match_origins) {
            TRY(rule.m_sites.try_append(TRY(parse_site(target.as_string()))));
            continue;
        }

        auto url = URL::Parser::basic_parse(target.as_string());
        if (!url.has_value())
            return Error::from_string_literal("Invalid site-compatibility origin");
        auto origin = url->origin();
        if (origin.is_opaque() || origin.serialize() != target.as_string())
            return Error::from_string_literal("Site-compatibility origins must be serialized tuple origins");
        TRY(rule.m_origins.try_append(move(origin)));
    }
    return rule;
}

ErrorOr<SiteCompatibilityRule> SiteCompatibilityRule::create(Vector<String> serialized_sites, Vector<UserAgentTransformation> transformations, Vector<String> exposed_interfaces)
{
    Vector<URL::Site> sites;
    TRY(sites.try_ensure_capacity(serialized_sites.size()));
    for (auto const& serialized_site : serialized_sites)
        TRY(sites.try_append(TRY(parse_site(serialized_site))));

    return SiteCompatibilityRule { move(sites), move(transformations), move(exposed_interfaces) };
}

SiteCompatibilityRule::SiteCompatibilityRule(Vector<URL::Site> sites, Vector<UserAgentTransformation> transformations, Vector<String> exposed_interfaces)
    : m_sites(move(sites))
    , m_user_agent_transformations(move(transformations))
    , m_exposed_interfaces(move(exposed_interfaces))
{
}

bool SiteCompatibilityRule::exposes_experimental_interface(StringView name) const
{
    return m_exposed_interfaces.contains_slow(name);
}

bool SiteCompatibilityRule::matches(URL::Site const& site) const
{
    return m_sites.contains_slow(site);
}

// Removes the product and the comment that follows it, if any.
static String remove_product(StringView user_agent, StringView name)
{
    StringBuilder builder;
    bool first = true;
    bool removing_comment = false;
    bool after_removed_product = false;
    for (auto token : user_agent.split_view(' ')) {
        if (removing_comment) {
            removing_comment = !token.ends_with(')');
            continue;
        }
        if (after_removed_product && token.starts_with('(')) {
            after_removed_product = false;
            removing_comment = !token.ends_with(')');
            continue;
        }
        after_removed_product = token.starts_with(name) && token.substring_view(name.length()).starts_with('/');
        if (after_removed_product)
            continue;
        if (!first)
            builder.append(' ');
        builder.append(token);
        first = false;
    }
    return MUST(builder.to_string());
}

static String cap_chromium_version(String const& user_agent, u32 maximum)
{
    GenericLexer lexer { user_agent.bytes_as_string_view() };
    while (!lexer.is_eof()) {
        bool is_chromium = lexer.consume_specific("Chrome/"sv);
        auto start = lexer.tell();
        auto version = lexer.consume_until(' ');
        if (is_chromium && version.find_first_split_view('.').to_number<u32>().value_or(0) > maximum)
            return MUST(String::formatted("{}{}.0.0.0{}", lexer.input().substring_view(0, start), maximum, lexer.remaining()));
        lexer.consume_specific(' ');
    }
    return user_agent;
}

String SiteCompatibilityRule::apply_user_agent_transformations(StringView user_agent) const
{
    auto transformed_user_agent = MUST(String::from_utf8(user_agent));
    for (auto transformation : m_user_agent_transformations) {
        switch (transformation) {
        case UserAgentTransformation::HideLadybird:
            transformed_user_agent = remove_product(transformed_user_agent, "Ladybird"sv);
            break;
        case UserAgentTransformation::HideChromium: {
            auto without_chrome = remove_product(transformed_user_agent, "Chrome"sv);
            // Without Chrome, the AppleWebKit and Safari products that came with it would read as Safari, whose events
            // we don't send. A User-Agent without Chrome, such as Safari's own, keeps them.
            if (without_chrome != transformed_user_agent) {
                for (auto product : { "AppleWebKit"sv, "Safari"sv })
                    without_chrome = remove_product(without_chrome, product);
            }
            transformed_user_agent = move(without_chrome);
            break;
        }
        }
    }
    if (m_max_chromium_major_version.has_value())
        return cap_chromium_version(transformed_user_agent, *m_max_chromium_major_version);
    return transformed_user_agent;
}

bool SiteCompatibilityRule::applies_to(URL::Site const& top_level_site, URL::Site const& site, URL::Origin const& origin) const
{
    return matches(top_level_site) || matches(site) || m_origins.contains_slow(origin);
}

Vector<String> SiteCompatibilityData::selectors_to_hide(URL::Origin const& top_level_origin, URL::Origin const& origin) const
{
    auto top_level_site = URL::Site::obtain(top_level_origin);
    auto site = URL::Site::obtain(origin);

    Vector<String> selectors;
    for (auto const& rule : m_rules) {
        if (!rule.hide_selectors().is_empty() && rule.applies_to(top_level_site, site, origin))
            selectors.extend(rule.hide_selectors());
    }
    return selectors;
}

String SiteCompatibilityData::user_agent_for(URL::Origin const& top_level_origin, URL::Origin const& origin, StringView default_user_agent) const
{
    auto top_level_site = URL::Site::obtain(top_level_origin);
    auto site = URL::Site::obtain(origin);

    auto user_agent = MUST(String::from_utf8(default_user_agent));
    for (auto const& rule : m_rules) {
        if (rule.applies_to(top_level_site, site, origin))
            user_agent = rule.apply_user_agent_transformations(user_agent);
    }
    return user_agent;
}

bool SiteCompatibilityData::exposes_experimental_interface(URL::Origin const& top_level_origin, URL::Origin const& origin, StringView name) const
{
    auto top_level_site = URL::Site::obtain(top_level_origin);
    auto site = URL::Site::obtain(origin);

    for (auto const& rule : m_rules) {
        if (rule.exposes_experimental_interface(name) && rule.applies_to(top_level_site, site, origin))
            return true;
    }
    return false;
}

ErrorOr<SiteCompatibilityData> SiteCompatibilityData::from_json(JsonValue const& value)
{
    if (!value.is_array())
        return Error::from_string_literal("Site-compatibility data must be a JSON array");

    SiteCompatibilityData data;
    auto const& rules = value.as_array();
    for (size_t i = 0; i < rules.size(); ++i)
        data.add_rule(TRY(SiteCompatibilityRule::from_json(rules.at(i))));
    return data;
}

}
