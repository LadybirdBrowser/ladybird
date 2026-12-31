/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/LexicalPath.h>
#include <AK/String.h>
#include <AK/Utf16String.h>
#include <LibCore/EventLoop.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibWebCommon/HTML/VisibilityState.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>

namespace {

void move_mouse_to(WebView::ViewImplementation& view, Web::DevicePixelPoint position)
{
    view.enqueue_input_event(Web::MouseEvent {
        .type = Web::MouseEvent::Type::MouseMove,
        .position = position,
        .screen_position = position,
        .browser_data = nullptr,
    });
}

void leave_view(WebView::ViewImplementation& view)
{
    view.enqueue_input_event(Web::MouseEvent {
        .type = Web::MouseEvent::Type::MouseLeave,
        .position = {},
        .screen_position = {},
        .browser_data = nullptr,
    });
}

}

// The UI shows a link-preview label while WebContent reports a hovered link, and hides it on the unhover report. A view
// hidden underneath the pointer (keyboard tab switch, minimized window) gets no Leave from its toolkit, so the UI sends
// WebContent the MouseLeave a real Leave would. And WebContent must end the hover on it, and report the link fresh once
// the pointer moves over it again, rather than treating it as a no-op because the link under the pointer never changed.
// And replacing the document ends the hover too, with the pointer resting: The link the page reported belongs to the
// outgoing document, and a keyboard navigation moves no pointer. But only the handler that reported the hover ends it
// that way: an iframe navigating underneath a hover in its parent document leaves the parent's link reported.

TEST_CASE(link_hover_status)
{
    Test::HeadlessTestEnvironment environment { "TestLinkHoverStatus"sv };

    auto app = TRY_OR_FAIL(environment.create_application());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });

    size_t loads_finished = 0;
    view->on_load_finish = [&](auto const&) { ++loads_finished; };

    // Wait out the initial about:blank load; navigating before it completes would drop the navigation.
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 1; });

    // A link over the top-left quarter of the viewport, with plain page below and to the right of it.
    view->load_html("<!DOCTYPE html><a href=\"https://example.com/\" style=\"position:fixed;left:0;top:0;width:400px;height:300px\">Link</a>"sv);
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 2; });

    size_t hovers_reported = 0;
    size_t unhovers_reported = 0;
    size_t unhovers_of_the_page_link = 0;
    Optional<URL::URL> hovered_url;
    view->on_link_hover = [&](auto const& url) {
        ++hovers_reported;
        hovered_url = url;
    };
    view->on_link_unhover = [&] {
        ++unhovers_reported;
        if (hovered_url.has_value() && hovered_url->serialize() == "https://example.com/parent"sv)
            ++unhovers_of_the_page_link;
        hovered_url.clear();
    };

    move_mouse_to(*view, { 20, 20 });
    Core::EventLoop::current().spin_until([&]() { return hovers_reported >= 1; });
    VERIFY(hovered_url.has_value());
    VERIFY(hovered_url->serialize() == "https://example.com/"sv);

    // A MouseLeave ends the hover, with the pointer's last position still over the link.
    leave_view(*view);
    Core::EventLoop::current().spin_until([&]() { return unhovers_reported >= 1; });
    VERIFY(!hovered_url.has_value());

    // The next move over the same link reports it again: The leave unset the pointer position WebContent tracks, so
    // the link is a fresh target, and not one the pointer never left.
    move_mouse_to(*view, { 20, 20 });
    Core::EventLoop::current().spin_until([&]() { return hovers_reported >= 2; });
    VERIFY(hovered_url.has_value());
    VERIFY(unhovers_reported == 1);

    // The UI sends the leave for a hidden view while the page is hidden, and in the browser WebContent handles input
    // at a rendering opportunity, which the compositor grants a hidden page none of — so the leave is handled once the
    // page is visible again, and must still end the hover then, before any move that follows it.
    view->set_system_visibility_state(Web::HTML::VisibilityState::Hidden);
    leave_view(*view);
    view->set_system_visibility_state(Web::HTML::VisibilityState::Visible);
    Core::EventLoop::current().spin_until([&]() { return unhovers_reported >= 2; });
    VERIFY(!hovered_url.has_value());
    VERIFY(hovers_reported == 2);

    move_mouse_to(*view, { 20, 20 });
    Core::EventLoop::current().spin_until([&]() { return hovers_reported >= 3; });
    VERIFY(hovered_url.has_value());

    // Moving off the link onto plain page reports the unhover, as before.
    move_mouse_to(*view, { 600, 500 });
    Core::EventLoop::current().spin_until([&]() { return unhovers_reported >= 3; });
    VERIFY(!hovered_url.has_value());
    VERIFY(hovers_reported == 3);

    move_mouse_to(*view, { 20, 20 });
    Core::EventLoop::current().spin_until([&]() { return hovers_reported >= 4; });
    VERIFY(hovered_url.has_value());

    // Replacing the document reports the unhover before the load finishes, with the pointer resting. WebContent sends
    // both reports over the one connection, in order, so the unhover is in by the time the load is.
    Test::replace_page_from_itself(*view, "<!DOCTYPE html><a href=\"https://example.org/\" style=\"position:fixed;left:0;top:0;width:400px;height:300px\">Link</a>"sv);
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 3; });
    VERIFY(unhovers_reported == 4);

    // The new document's link at the same spot is a fresh target: the frame that shows it moves the hover to it where
    // that frame lands ahead of the load, and the pointer's next move does otherwise.
    move_mouse_to(*view, { 20, 20 });
    Core::EventLoop::current().spin_until([&]() { return hovers_reported >= 5; });
    VERIFY(hovered_url.has_value());
    VERIFY(hovered_url->serialize() == "https://example.org/"sv);

    // A page with an iframe over the top-left quarter, holding a link that fills it, and a link of the page's own over
    // the top-right quarter. The page retitles itself on each load of the iframe, so the test can wait one out.
    Utf16String last_title;
    view->on_title_change = [&](auto const& title) { last_title = title; };
    Test::replace_page_from_itself(*view, R"~~~(<!DOCTYPE html>
<iframe id="frame" style="position:fixed;left:0;top:0;width:400px;height:300px;border:0" srcdoc="<a href='https://example.com/in-iframe' style='position:fixed;left:0;top:0;width:400px;height:300px'>Link</a>"></iframe>
<a id="page_link" href="https://example.com/parent" style="position:fixed;left:400px;top:0;width:400px;height:300px">Link</a>
<script>
page_link.addEventListener("mouseover", () => { document.title = "over the page link"; });
let frame_loads = 0;
frame.addEventListener("load", () => { document.title = "frame load " + (++frame_loads); });
function navigate_frame() { frame.srcdoc = frame.getAttribute("srcdoc") + "<!-- " + frame_loads + " -->"; }
</script>)~~~"sv);
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 4; });
    // The pointer rested on the previous page's link, so that page's replacement reported the unhover.
    VERIFY(unhovers_reported == 5);

    // The iframe's own handler reports its link. And the iframe navigating underneath the pointer replaces the document
    // that link is in, so it reports the unhover, with the pointer resting.
    move_mouse_to(*view, { 20, 20 });
    Core::EventLoop::current().spin_until([&]() { return hovers_reported >= 6; });
    VERIFY(hovered_url->serialize() == "https://example.com/in-iframe"sv);
    view->run_javascript("navigate_frame()"_string);
    Core::EventLoop::current().spin_until([&]() { return unhovers_reported >= 6; });
    Core::EventLoop::current().spin_until([&]() { return last_title == "frame load 2"sv; });

    // The new iframe document's link is a fresh target. Then over to the page's own link: Either the iframe's handler
    // hears that the pointer left the iframe, and reports the unhover, before the page's handler reports the page's
    // link — or a hover of the render clock reports the page's link first, and the iframe's handler then leaves it be,
    // since it's no link of the iframe's.
    move_mouse_to(*view, { 20, 20 });
    Core::EventLoop::current().spin_until([&]() { return hovers_reported >= 7; });
    VERIFY(hovered_url->serialize() == "https://example.com/in-iframe"sv);
    // The page's handler reports its link after it fires mouseover at it. By then, the iframe's handler has sent all it
    // will for the move, and in neither order may it have ended the page's link.
    move_mouse_to(*view, { 600, 20 });
    Core::EventLoop::current().spin_until([&]() {
        return last_title == "over the page link"sv && hovered_url.has_value() && hovered_url->serialize() == "https://example.com/parent"sv;
    });
    VERIFY(unhovers_of_the_page_link == 0);

    // So, the iframe navigating now must leave the page's link reported: The hover the client shows is the page's
    // handler's to end, not the iframe's. The iframe's load comes after any unhover its replacement would have sent.
    view->run_javascript("navigate_frame()"_string);
    Core::EventLoop::current().spin_until([&]() { return last_title == "frame load 3"sv; });
    VERIFY(unhovers_of_the_page_link == 0);
    VERIFY(hovered_url->serialize() == "https://example.com/parent"sv);

    // Back over the iframe's link, then a new top-level document: The iframe dies along with the old one, and its
    // handler reports the link gone as the iframe's document is destroyed. The iframe has the move ahead of the page, so
    // the page may hover from the pointer's last position for a moment. What counts is that no link is left.
    move_mouse_to(*view, { 20, 20 });
    Core::EventLoop::current().spin_until([&]() { return hovered_url.has_value() && hovered_url->serialize() == "https://example.com/in-iframe"sv; });
    Test::replace_page_from_itself(*view, "<!DOCTYPE html><p>Plain</p>"sv);
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 5; });
    VERIFY(!hovered_url.has_value());

    Test::replace_page_from_itself(*view, R"~~~(<!DOCTYPE html>
<style>iframe:hover { background: red; }</style>
<a href="https://example.org/parent" onmousemove="document.title = 'over parent link'" style="position:fixed;left:500px;top:0;width:300px;height:150px">Parent</a>
<iframe id="frame" style="position:fixed;inset:0;border:0" srcdoc="
    <a href='https://example.org/child' style='position:fixed;inset:0'>Link</a>
    <script>
        const link = document.querySelector('a');
        // Give the iframe's render clock time to hover the move before the click.
        link.onmousemove = () => {
            setTimeout(() => requestAnimationFrame(() => parent.document.title = 'over child link'), 100);
        };
        link.onclick = function(event) {
            event.preventDefault();
            this.style.display = 'none';
        };
        // Let the parent's render clock report the view exit while the child is still handling it.
        link.addEventListener('mouseout', () => {
            const end = performance.now() + 80;
            while (performance.now() < end) {}
        }, { once: true });
        link.onmouseout = () => {
            requestAnimationFrame(() => parent.document.title = 'left child link');
        };
    </script>"></iframe>)~~~"sv);
    Core::EventLoop::current().spin_until([&]() { return loads_finished >= 6; });
    auto hover_child_link = [&](Web::DevicePixelPoint position) {
        move_mouse_to(*view, position);
        Core::EventLoop::current().spin_until([&]() { return last_title == "over child link"sv; });
        VERIFY(hovered_url.has_value());
        VERIFY(hovered_url->serialize() == "https://example.org/child"sv);
    };

    hover_child_link({ 20, 20 });
    leave_view(*view);
    Core::EventLoop::current().spin_until([&]() { return last_title == "left child link"sv; });
    EXPECT(!hovered_url.has_value());

    hover_child_link({ 20, 20 });
    move_mouse_to(*view, { 600, 500 });
    Core::EventLoop::current().spin_until([&]() { return last_title == "left child link"sv; });
    EXPECT(!hovered_url.has_value());

    move_mouse_to(*view, { 600, 20 });
    Core::EventLoop::current().spin_until([&]() {
        return last_title == "over parent link"sv && hovered_url.has_value() && hovered_url->serialize() == "https://example.org/parent"sv;
    });
    view->run_javascript(R"~~~(
        frame.contentDocument.querySelector("a").onmouseover = () => {
            requestAnimationFrame(() => document.title = "frame under pointer");
        };
        frame.style.left = "500px";
    )~~~"_string);
    Core::EventLoop::current().spin_until([&]() { return last_title == "frame under pointer"sv; });
    EXPECT(hovered_url.has_value() && hovered_url->serialize() == "https://example.org/child"sv);

    Web::DevicePixelPoint click_position { 520, 20 };
    hover_child_link(click_position);
    for (auto type : { Web::MouseEvent::Type::MouseDown, Web::MouseEvent::Type::MouseUp }) {
        view->enqueue_input_event(Web::MouseEvent {
            .type = type,
            .position = click_position,
            .screen_position = click_position,
            .button = Web::UIEvents::MouseButton::Primary,
            .buttons = type == Web::MouseEvent::Type::MouseDown ? Web::UIEvents::MouseButton::Primary : Web::UIEvents::MouseButton::None,
            .click_count = type == Web::MouseEvent::Type::MouseDown ? 1 : 0,
            .browser_data = nullptr,
        });
    }
    Core::EventLoop::current().spin_until([&]() { return last_title == "left child link"sv; });
    VERIFY(!hovered_url.has_value());

    outln("PASS: a MouseLeave, a document replacement or hiding a clicked iframe link ends the hover");
}
