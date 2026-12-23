/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/Find.h>
#include <AK/LexicalPath.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>

// The DOM tree that DevTools inspects takes in the document of each nested navigable in the same process, and reads
// its layout. A nested document whose layout is stale when the tree is requested must not crash WebContent.

static JsonObject const* find_element(JsonObject const& node, StringView name)
{
    if (auto node_name = node.get_string("name"sv); node_name.has_value() && *node_name == name)
        return &node;
    auto children = node.get_array("children"sv);
    if (!children.has_value())
        return nullptr;
    for (auto const& child : children->values()) {
        if (!child.is_object())
            continue;
        if (auto const* element = find_element(child.as_object(), name))
            return element;
    }
    return nullptr;
}

// The counter's value, as the tree shows it in the iframe's own document (not in the srcdoc attribute that holds it).
static Optional<u64> counter_in_iframe_document(JsonObject const& tree)
{
    auto const* iframe = find_element(tree, "IFRAME"sv);
    if (!iframe)
        return {};
    auto iframe_children = iframe->get_array("children"sv);
    if (!iframe_children.has_value() || iframe_children->size() != 1 || !iframe_children->at(0).is_object())
        return {};
    auto const& content_document = iframe_children->at(0).as_object();
    if (content_document.get_string("type"sv) != "document"sv)
        return {};
    auto const* counter = find_element(content_document, "SPAN"sv);
    if (!counter)
        return {};
    auto counter_children = counter->get_array("children"sv);
    if (!counter_children.has_value() || counter_children->size() != 1 || !counter_children->at(0).is_object())
        return {};
    auto text = counter_children->at(0).as_object().get_string("text"sv);
    if (!text.has_value())
        return {};
    return text->to_number<u64>();
}

TEST_CASE(inspect_dom_tree_with_stale_nested_layout)
{
    Test::HeadlessTestEnvironment environment { "TestInspectDOMTree"sv };

    auto app = TRY_OR_FAIL(environment.create_application());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });

    size_t loads_finished = 0;
    bool crashed = false;
    view->on_load_finish = [&](auto const&) { ++loads_finished; };
    view->on_web_content_crashed = [&](auto) { crashed = true; };
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 1; });

    // The iframe's text changes every millisecond, so its document's layout is stale nearly all the time.
    view->load_html(R"html(<!DOCTYPE html>
<iframe srcdoc="<span id=counter>0</span>" onload="
    let n = 0;
    const counter = this.contentDocument.getElementById('counter');
    setInterval(() => counter.textContent = ++n, 1);
"></iframe>)html"sv);
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 2 || crashed; });
    VERIFY(!crashed);

    size_t trees_received = 0;
    Optional<u64> last_counter;
    static constexpr size_t tree_requests = 50;
    for (size_t request = 1; request <= tree_requests; ++request) {
        view->inspect_dom_tree([&](ErrorOr<JsonValue> tree) {
            last_counter = counter_in_iframe_document(MUST(move(tree)).as_object());
            VERIFY(last_counter.has_value());
            ++trees_received;
        });
        Core::EventLoop::current().spin_until([&]() { return trees_received >= request || crashed; });
        VERIFY(!crashed);
    }

    // The tree shows the iframe's document as it is by then, after its timer has updated the counter.
    VERIFY(*last_counter > 0);

    outln("PASS: The DOM tree of a page whose nested document's layout is stale is inspected without a crash");
}

// Names the nodes that DevTools refers to by their ids after their id attribute, or their name if they have none.
static void name_nodes(JsonObject const& node, HashMap<i64, String>& names)
{
    auto name = node.get_string("name"sv).value_or({});
    if (auto attributes = node.get_object("attributes"sv); attributes.has_value())
        name = attributes->get_string("id"sv).value_or(name);
    if (auto id = node.get_integer<i64>("id"sv); id.has_value())
        names.set(*id, name);
    if (auto children = node.get_array("children"sv); children.has_value()) {
        for (auto const& child : children->values())
            name_nodes(child.as_object(), names);
    }
}

static JsonValue with_named_nodes(JsonValue const& value, HashMap<i64, String> const& names)
{
    if (value.is_array()) {
        JsonArray array;
        for (auto const& item : value.as_array().values())
            array.must_append(with_named_nodes(item, names));
        return array;
    }
    if (value.is_object()) {
        JsonObject object;
        value.as_object().for_each_member([&](auto const& key, auto const& member) {
            if (key.is_one_of("domElementUniqueId"sv, "inheritedNodeId"sv, "nodeId"sv))
                object.set(key, names.get(member.template get_integer<i64>().value()).value());
            else
                object.set(key, with_named_nodes(member, names));
        });
        return object;
    }
    return value;
}

// The rules applied to an element, those it inherits from, and those of its ::before, as DevTools receives them.
TEST_CASE(inspect_applied_style_rules)
{
    Test::HeadlessTestEnvironment environment { "TestInspectAppliedStyleRules"sv };

    auto app = TRY_OR_FAIL(environment.create_application());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto read_file = [](StringView path) -> ErrorOr<ByteBuffer> {
        auto file = TRY(Core::File::open(path, Core::File::OpenMode::Read));
        return file->read_until_eof();
    };
    auto page = TRY_OR_FAIL(read_file("AppliedStyleRules/page.html"sv));
    auto expected = TRY_OR_FAIL(read_file("AppliedStyleRules/expected.txt"sv));

    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });

    size_t loads_finished = 0;
    bool crashed = false;
    view->on_load_finish = [&](auto const&) { ++loads_finished; };
    view->on_web_content_crashed = [&](auto) { crashed = true; };
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 1; });

    view->load_html(StringView { page });
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 2 || crashed; });
    VERIFY(!crashed);

    HashMap<i64, String> names;
    view->inspect_dom_tree([&](ErrorOr<JsonValue> tree) { name_nodes(MUST(move(tree)).as_object(), names); });
    Core::EventLoop::current().spin_until([&]() { return !names.is_empty() || crashed; });
    VERIFY(!crashed);

    StringBuilder actual;
    auto inspect = [&](StringView name, Optional<Web::CSS::PseudoElement> pseudo_element, bool inherited) {
        auto id = find_if(names.begin(), names.end(), [&](auto const& entry) { return entry.value == name; })->key;
        Optional<JsonValue> rules;
        JsonObject options;
        options.set("inherited"sv, inherited);
        view->inspect_dom_node(Web::UniqueNodeID { id }, WebView::DOMNodeProperties::Type::AppliedStyleRules, pseudo_element, move(options), [&](WebView::DOMNodeProperties properties) { rules = move(properties.properties); });
        Core::EventLoop::current().spin_until([&]() { return rules.has_value() || crashed; });
        VERIFY(!crashed);
        actual.appendff("{}{}{}:\n", name, pseudo_element.has_value() ? "::before"sv : ""sv, inherited ? " with inherited rules"sv : ""sv);
        if (!rules->is_array()) {
            actual.appendff("{}\n", rules->serialized());
            return;
        }
        for (auto const& rule : rules->as_array().values())
            actual.appendff("{}\n", with_named_nodes(rule, names).serialized());
    };
    inspect("target"sv, {}, false);
    inspect("target"sv, Web::CSS::PseudoElement::Before, false);
    inspect("span"sv, {}, true);
    inspect("bold"sv, {}, true);
    inspect("rect"sv, {}, false);
    inspect("in-host"sv, {}, true);
    EXPECT_EQ(actual.string_view(), StringView { expected });
}
