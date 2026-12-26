/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonObject.h>
#include <AK/LexicalPath.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibGfx/SystemTheme.h>
#include <LibURL/URL.h>
#include <LibWebCommon/WebView/Utilities.h>
#include <LibWebView/Application.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionPopup.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/HeadlessWebView.h>

namespace WebView {

Gfx::IntSize ExtensionPopup::clamped_size(Gfx::IntSize size)
{
    return {
        clamp(size.width(), minimum_size.width(), maximum_size.width()),
        clamp(size.height(), minimum_size.height(), maximum_size.height()),
    };
}

ExtensionPopup::ExtensionPopup(u64 owner_view_id, String extension_id, ExtensionButton button)
    : m_owner_view_id(owner_view_id)
    , m_extension_id(move(extension_id))
    , m_button(button)
    , m_resize_timer(Core::Timer::create_single_shot(resize_delay, [this] { size_may_have_settled(); }))
    , m_show_incomplete_timer(Core::Timer::create_single_shot(longest_wait_to_be_complete, [this] {
        if (has_something_to_show())
            show();
    }))
    , m_show_timer(Core::Timer::create_single_shot(longest_wait_to_show, [this] { show(); }))
{
}

ExtensionPopup::~ExtensionPopup()
{
    m_resize_timer->stop();
    m_show_incomplete_timer->stop();
    m_show_timer->stop();
    if (auto on_load = move(m_on_load_for_testing))
        on_load("The popup closed before its page loaded"_string);
}

void ExtensionPopup::attach_to_view()
{
    auto& view = this->view();
    auto close_later = [weak_this = make_weak_ptr()] {
        // NB: The view is not destroyed while it calls back.
        Core::deferred_invoke([weak_this] {
            if (weak_this)
                Application::the().close_extension_popup(weak_this->owner_view_id());
        });
    };
    view.on_close = [close_later] { close_later(); };
    view.on_web_content_crashed = [close_later](auto) { close_later(); };
    // NB: The view belongs to the popup, so it calls back only while the popup is there.
    view.on_preferred_size_change = [this](Gfx::IntSize size, Web::DevicePixelSize viewport_size) {
        did_change_preferred_size(size, viewport_size);
    };
    view.on_first_paint = [this](Web::HTML::CrossProcessId document_id, bool is_contentful, u64 frame_generation) {
        // The page that the popup is leaving may still paint until the next one takes its place, which says nothing
        // about that one.
        if (document_id == m_departing_document_id)
            return;
        if (m_painted_document_id != document_id) {
            m_painted_document_id = document_id;
            m_content_frame_generation.clear();
            m_show_incomplete_timer->stop();
        }
        if (is_contentful && !m_content_frame_generation.has_value())
            m_content_frame_generation = frame_generation;
        did_load_or_paint();
    };
    view.on_frame_presented = [this] { show_if_ready(); };

    view.on_request_before_unload = [](auto const&, auto on_complete) { on_complete(true); };

    ViewImplementation::NavigationListener listener;
    // A popup may go to another page before it is shown, which then has to be ready itself.
    listener.on_load_start = [weak_this = make_weak_ptr()](URL::URL const&) {
        if (!weak_this)
            return;
        weak_this->m_has_loaded = false;
        if (weak_this->view().has_traversable())
            weak_this->m_departing_document_id = weak_this->view().traversable().active_document().id();
        weak_this->m_painted_document_id.clear();
        weak_this->m_content_frame_generation.clear();
        weak_this->m_show_incomplete_timer->stop();
    };
    listener.on_load_finish = [weak_this = make_weak_ptr()](URL::URL const&) {
        if (!weak_this)
            return;
        if (auto on_load = move(weak_this->m_on_load_for_testing))
            on_load(String {});
        if (!weak_this)
            return;
        weak_this->m_has_loaded = true;
        weak_this->did_load_or_paint();
        Application::the().extension_popup_state_may_have_changed(weak_this->owner_view_id());
    };
    view.add_navigation_listener(move(listener));
}

void ExtensionPopup::load(URL::URL const& url)
{
    m_origin = url.origin();
    if (!m_is_shown)
        m_show_timer->start();
    view().load_from_browser_ui(url);
}

bool ExtensionPopup::may_show(URL::URL const& url) const
{
    return m_origin.has_value() && url.origin().is_same_origin(*m_origin);
}

// The size that the page asks for comes from the extension's process, so it is only kept within the limits of a popup.
void ExtensionPopup::did_change_preferred_size(Gfx::IntSize size, Web::DevicePixelSize viewport_size)
{
    m_pending_size = clamped_size(size);

    // A page that asks for a size that it had before may go back and forth between sizes each time it is given one.
    auto had_size_before = m_pending_size != m_size && m_sizes_taken_before_show.contains_slow(m_pending_size);
    if (m_is_shown || had_size_before) {
        // A page whose size changes all the time still resizes the popup once in a while.
        if (!m_resize_timer->is_active())
            m_resize_timer->start();
        return;
    }

    // A popup that is not shown yet can change size without anyone seeing it, so it takes each new size at once. The
    // page then reports its size again at the viewport of that size. A report from an earlier viewport says nothing
    // about that size.
    if (m_pending_size != m_size)
        take_pending_size();
    else if (viewport_size == view().viewport_size() && m_viewport_before_resize != viewport_size)
        m_viewport_before_resize.clear();
    show_if_ready();
}

// What a page that the popup has left painted says nothing about the page that it shows now.
bool ExtensionPopup::has_painted()
{
    return m_painted_document_id.has_value() && *m_painted_document_id == view().traversable().active_document().id();
}

bool ExtensionPopup::shows_content()
{
    return m_content_frame_generation.has_value() && has_painted();
}

bool ExtensionPopup::has_something_to_show()
{
    return shows_content() || (m_has_loaded && has_painted());
}

bool ExtensionPopup::has_presented_content()
{
    return shows_content() && view().page().presented_frame_generation() >= *m_content_frame_generation;
}

void ExtensionPopup::did_load_or_paint()
{
    if (m_is_shown)
        return;
    if (has_something_to_show())
        m_show_incomplete_timer->start();
    show_if_ready();
}

void ExtensionPopup::take_pending_size()
{
    if (!m_is_shown) {
        m_sizes_taken_before_show.append(m_size);
        m_viewport_before_resize = view().viewport_size();
        m_resize_timer->stop();
    }
    m_size = m_pending_size;
    did_resize(m_size);
    Application::the().extension_popup_state_may_have_changed(m_owner_view_id);
}

void ExtensionPopup::size_may_have_settled()
{
    // A page that reports nothing at the viewport of the popup's size is waited for no longer.
    if (m_pending_size != m_size)
        take_pending_size();
    else
        m_viewport_before_resize.clear();
    show_if_ready();
}

void ExtensionPopup::show_if_ready()
{
    if (m_is_shown || !m_has_loaded || !shows_content())
        return;

    // A page that has not reported its size at the viewport of the popup's size yet is waited for until the timer runs
    // out.
    if (m_viewport_before_resize.has_value()) {
        if (!m_resize_timer->is_active())
            m_resize_timer->start();
        return;
    }

    if (has_presented_content())
        show();
}

void ExtensionPopup::show()
{
    m_show_incomplete_timer->stop();
    m_show_timer->stop();
    m_is_shown = true;
    did_become_ready_to_show();
    Application::the().extension_popup_state_may_have_changed(m_owner_view_id);
}

String ExtensionPopup::state_for_testing(ViewImplementation const& view)
{
    JsonObject state;
    state.set("url"sv, this->view().url().serialize());
    state.set("width"sv, m_size.width());
    state.set("height"sv, m_size.height());
    state.set("isShown"sv, m_is_shown);
    state.set("acceptsInput"sv, this->view().accepts_input());
    state.set("ownedByThisTab"sv, m_owner_view_id == view.view_id());
    return state.serialized();
}

// The view of a popup in a browser that shows no windows, which renders and takes input from the start.
class HeadlessExtensionPopupView final : public HeadlessWebView {
public:
    AK_ALLOC_WITH_KMALLOC;

    static ErrorOr<NonnullOwnPtr<HeadlessExtensionPopupView>> create(ViewImplementation& owner_view, StringView extension_id)
    {
        auto theme_path = LexicalPath::join(s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
        auto theme = TRY(Gfx::load_system_theme(theme_path.string()));
        auto view = adopt_own(*new HeadlessExtensionPopupView(move(theme), owner_view));
        TRY(view->initialize_tab(Web::HTML::VisibilityState::Visible, Application::the().create_traversable_for_extension_popup(owner_view, extension_id)));
        return view;
    }

private:
    HeadlessExtensionPopupView(Core::AnonymousBuffer theme, ViewImplementation& owner_view)
        : HeadlessWebView(move(theme), ExtensionPopup::minimum_size.to_type<Web::DevicePixels>(), owner_view.is_private())
    {
        m_is_extension_popup = true;
        // A popup can change its URL without loading a new document or resizing.
        on_url_change = [owner_view_id = owner_view.view_id()](auto const&) {
            Application::the().extension_popup_state_may_have_changed(owner_view_id);
        };
        on_request_alert = [this](auto const&, auto const&) { alert_closed(); };
        on_request_confirm = [this](auto const&, auto const&) { confirm_closed(false); };
        on_request_prompt = [this](auto const&, auto const&, auto const&) { prompt_closed({}); };
        set_owner_view(owner_view);
    }
};

class HeadlessExtensionPopup final : public ExtensionPopup {
public:
    AK_ALLOC_WITH_KMALLOC;

    HeadlessExtensionPopup(u64 owner_view_id, String extension_id, ExtensionButton button, NonnullOwnPtr<HeadlessExtensionPopupView> view)
        : ExtensionPopup(owner_view_id, move(extension_id), button)
        , m_view(move(view))
    {
        attach_to_view();
    }

    virtual ViewImplementation& view() override { return *m_view; }

private:
    // NB: The size is in the pixels of the UI, of which a device pixel is a fraction, as in a window that a UI shows.
    virtual void did_resize(Gfx::IntSize size) override
    {
        auto device_size = size.to_type<double>() * m_view->device_pixel_ratio();
        m_view->reset_viewport_size(device_size.to_type<int>().to_type<Web::DevicePixels>());
    }
    virtual void did_become_ready_to_show() override { }

    NonnullOwnPtr<HeadlessExtensionPopupView> m_view;
};

OwnPtr<ExtensionPopup> Application::create_extension_popup(ViewImplementation& owner_view, String extension_id, ExtensionButton button)
{
    auto view = HeadlessExtensionPopupView::create(owner_view, extension_id);
    if (view.is_error()) {
        warnln("Unable to open the popup of the extension {}: {}", extension_id, view.error());
        return {};
    }
    return make<HeadlessExtensionPopup>(owner_view.view_id(), move(extension_id), button, view.release_value());
}

ErrorOr<Application::PopupTarget, String> Application::extension_popup_target(ViewImplementation const& owner_view, StringView extension_id, Optional<ExtensionButton> requested) const
{
    RefPtr<Extension> extension;
    if (m_extension_registry) {
        for (auto const& candidate : m_extension_registry->extensions()) {
            if (candidate->id() == extension_id && candidate->is_loaded())
                extension = candidate;
        }
    }
    if (!extension)
        return "No extension has this ID"_string;

    // Only the user's click on the toolbar of a tab opens a popup, which is part of that tab.
    if (!owner_view.is_exposed_to_webdriver())
        return "Only a tab has the toolbar buttons of extensions"_string;
    if (!extension->may_run_in(owner_view.is_private()))
        return "The extension does not run in private browsing"_string;

    auto button = requested.value_or(extension->primary_button());
    return PopupTarget { TRY(extension->popup_url(owner_view.view_id(), button)), button };
}

ErrorOr<void, String> Application::open_extension_popup(ViewImplementation& owner_view, StringView extension_id, Optional<ExtensionButton> requested)
{
    auto target = TRY(extension_popup_target(owner_view, extension_id, requested));

    // A tab has one popup at most, so another one closes the one that is open.
    close_extension_popup(owner_view.view_id());
    auto popup = create_extension_popup(owner_view, MUST(String::from_utf8(extension_id)), target.button);
    if (!popup)
        return "Unable to open the popup"_string;
    auto& opened_popup = *popup;
    m_extension_popups.set(owner_view.view_id(), popup.release_nonnull());
    opened_popup.load(target.url);
    refresh_tab_list();
    extension_popup_state_may_have_changed(owner_view.view_id());
    return {};
}

// NB: A popup's view may call back as it goes away, so the popup is no longer one that is open by then.
void Application::close_extension_popup(u64 owner_view_id)
{
    if (!m_extension_popups.take(owner_view_id).has_value())
        return;
    refresh_tab_list();
    extension_popup_state_may_have_changed(owner_view_id);
}

String Application::extension_popup_state_for_testing(ViewImplementation const& owner_view)
{
    auto* popup = extension_popup_of_tab(owner_view.view_id());
    return popup ? popup->state_for_testing(owner_view) : "null"_string;
}

void Application::when_extension_popup_state_changes_for_testing(ViewImplementation const& owner_view, String state, Function<void(String)> on_change)
{
    auto current_state = extension_popup_state_for_testing(owner_view);
    if (current_state != state) {
        on_change(move(current_state));
        return;
    }
    m_extension_popup_state_waiters_for_testing.ensure(owner_view.view_id()).append({ move(state), move(on_change) });
}

void Application::extension_popup_state_may_have_changed(u64 owner_view_id)
{
    auto waiters = m_extension_popup_state_waiters_for_testing.find(owner_view_id);
    if (waiters == m_extension_popup_state_waiters_for_testing.end())
        return;
    auto owner_view = ViewImplementation::find_view_by_id(owner_view_id);
    if (!owner_view.has_value())
        return;
    auto current_state = extension_popup_state_for_testing(*owner_view);
    Vector<ExtensionPopupStateWaiter> still_waiting;
    Vector<ExtensionPopupStateWaiter> changed;
    for (auto& waiter : waiters->value)
        (waiter.state == current_state ? still_waiting : changed).append(move(waiter));
    if (still_waiting.is_empty())
        m_extension_popup_state_waiters_for_testing.remove(owner_view_id);
    else
        waiters->value = move(still_waiting);
    for (auto& waiter : changed)
        waiter.on_change(current_state);
}

void Application::close_all_extension_popups()
{
    if (m_extension_popups.is_empty())
        return;
    auto popups = move(m_extension_popups);
    refresh_tab_list();
}

ExtensionPopup* Application::extension_popup_of_tab(u64 owner_view_id)
{
    return m_extension_popups.get(owner_view_id).value_or(nullptr);
}

ExtensionPopup* Application::extension_popup_with_view(u64 view_id)
{
    for (auto& [owner_view_id, popup] : m_extension_popups) {
        if (popup->view().view_id() == view_id)
            return popup.ptr();
    }
    return nullptr;
}

bool Application::extension_popup_may_show(u64 view_id, URL::URL const& url)
{
    auto* popup = extension_popup_with_view(view_id);
    return popup && popup->may_show(url);
}

void Application::view_will_be_destroyed(u64 view_id)
{
    m_extension_popup_state_waiters_for_testing.remove(view_id);
    // The popup goes away with the tab that it is part of, once that tab is gone.
    auto* popup = extension_popup_of_tab(view_id);
    if (!popup)
        return;
    Core::deferred_invoke([weak_popup = popup->make_weak_ptr(), view_id] {
        if (weak_popup)
            Application::the().close_extension_popup(view_id);
    });
}

}
