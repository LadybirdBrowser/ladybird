/*
 * Copyright (c) 2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <AK/AnyOf.h>
#include <AK/Base64.h>
#include <AK/CharacterTypes.h>
#include <AK/Debug.h>
#include <AK/Error.h>
#include <AK/Find.h>
#include <AK/NeverDestroyed.h>
#include <AK/NumericLimits.h>
#include <AK/Random.h>
#include <AK/ScopeGuard.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <LibCompositing/FrameFitting.h>
#include <LibCompositing/PausedDebuggerOverlay.h>
#include <LibCore/EventLoop.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/Timer.h>
#include <LibFetch/HTML/PotentialCORSRequest.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGfx/ImageFormats/PNGWriter.h>
#include <LibGfx/Palette.h>
#include <LibGfx/SharedImageBuffer.h>
#include <LibHTTP/HeaderList.h>
#include <LibIPC/BufferCopiedOnReceipt.h>
#include <LibIPC/ReplyPromise.h>
#include <LibURL/InternalURLs.h>
#include <LibWebCommon/CSS/SystemColor.h>
#include <LibWebCommon/Geolocation/GeolocationPositionErrorCode.h>
#include <LibWebCommon/HTML/URLLength.h>
#include <LibWebCommon/Infra/Strings.h>
#include <LibWebCommon/Loader/ContentBlocking.h>
#include <LibWebCommon/Loader/DownloadFilename.h>
#include <LibWebCommon/WebDriver/Error.h>
#include <LibWebCommon/WebDriver/Input.h>
#include <LibWebCommon/WebDriver/Screenshot.h>
#include <LibWebCommon/WebView/Utilities.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalBrowsingContextGroup.h>
#include <LibWebView/CanonicalNavigation.h>
#include <LibWebView/CanonicalSessionHistoryEntry.h>
#include <LibWebView/CrashReportOutbox.h>
#include <LibWebView/CrashReportReview.h>
#include <LibWebView/DisplayCaptureManager.h>
#include <LibWebView/ExtensionActions.h>
#include <LibWebView/ExtensionIdentity.h>
#include <LibWebView/ExtensionMenus.h>
#include <LibWebView/ExtensionOmnibox.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/ExtensionWebNavigation.h>
#include <LibWebView/HelperProcess.h>
#include <LibWebView/HistoryDebug.h>
#include <LibWebView/PageHost.h>
#include <LibWebView/PageKeeper.h>
#include <LibWebView/PageSnapshotList.h>
#include <LibWebView/PageTranslation.h>
#include <LibWebView/PermissionManager.h>
#include <LibWebView/PictureInPictureManager.h>
#include <LibWebView/ProcessResponsiveness.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/RequestServerSiteBindings.h>
#include <LibWebView/SessionHistory.h>
#include <LibWebView/TabDiscarder.h>
#include <LibWebView/TabPerformanceMonitor.h>
#include <LibWebView/URL.h>
#include <LibWebView/UserAgent.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebDriverBiDi.h>
#include <LibWebView/WebUI/ApplicationWebUI.h>
#include <LibWebView/WebUI/SettingsUI.h>
#include <math.h>

namespace WebView {

// The context menu that a page last asked for.
struct ViewImplementation::PendingContextMenu {
    AK_ALLOC_WITH_KMALLOC;

    struct Link {
        WebContentPage::NavigationFromPage navigation;
        Optional<ByteString> download_filename;
    };

    struct Resource {
        WebContentPage::NavigationFromPage navigation;
        Web::Fetch::Infrastructure::Request::Destination destination;
        Web::HTML::ResourceRequestSettings request_settings;
        Optional<String> image_mime_type;
    };

    u64 id { 0 };
    Optional<Link> link;
    Optional<Resource> resource;
};

static HashMap<u64, ViewImplementation*>& all_views()
{
    static NeverDestroyed<HashMap<u64, ViewImplementation*>> views;
    return *views;
}

// NB: WebDriver BiDi names the navigable that is gone a browsing context, whose error code is no such frame.
static Web::WebDriver::ErrorCode error_code_for_a_navigable_that_is_gone(auto protocol)
{
    return protocol == decltype(protocol)::BiDi ? Web::WebDriver::ErrorCode::NoSuchFrame : Web::WebDriver::ErrorCode::NoSuchWindow;
}

static void fail_webdriver_content_commands_after_window_close(auto const& commands)
{
    for (auto const& command : commands)
        Application::the().complete_webdriver_content_command(command.key, Web::WebDriver::Error::from_code(error_code_for_a_navigable_that_is_gone(command.value.protocol), "Window closed while executing the command"sv));
}

static u64 s_view_count = 1; // This has to start at 1 for Firefox DevTools.

void ViewImplementation::for_each_view(Function<IterationDecision(ViewImplementation&)> callback)
{
    for (auto& view : all_views()) {
        if (callback(*view.value) == IterationDecision::Break)
            break;
    }
}

Optional<ViewImplementation&> ViewImplementation::find_view_by_id(u64 id)
{
    if (auto view = all_views().get(id); view.has_value())
        return *view.value();
    return {};
}

Optional<ViewImplementation&> ViewImplementation::tab_view()
{
    if (!m_owner_view_id.has_value())
        return find_view_by_id(view_id());
    if (!m_owner_document)
        return {};
    return find_view_by_id(*m_owner_view_id);
}

void ViewImplementation::set_owner_view(ViewImplementation& owner_view)
{
    VERIFY(!m_owner_view_id.has_value());
    m_owner_view_id = owner_view.view_id();
    ++owner_view.m_owned_view_count;
    m_counts_as_owned_view = true;
    owner_view.did_change_activity();
}

bool ViewImplementation::shows_developer_tools() const
{
    if (!m_owner_view_id.has_value() || !has_traversable())
        return false;
    auto page = traversable().display_page();
    return page && page->client().hosted_web_ui() == "devtools"sv;
}

void ViewImplementation::stop_counting_as_owned_view()
{
    if (!exchange(m_counts_as_owned_view, false))
        return;
    if (auto owner = find_view_by_id(*m_owner_view_id); owner.has_value())
        --owner->m_owned_view_count;
}

void ViewImplementation::did_leave_owners_tab(Badge<PictureInPictureWindow>)
{
    m_owner_document = nullptr;
    // NB: A window that left its owner's tab is hidden until its page closes, so the user doesn't see it anymore.
    stop_counting_as_owned_view();

    // Whether a process may capture audio depends on the tabs its pages are part of.
    traversable().for_each_hosting_page([](WebContentPage& page) {
        page.client().update_capture_permissions();
    });
}

ViewImplementation::ViewImplementation(IsPrivate is_private)
    : m_is_private(is_private)
    , m_session(Application::session_for_new_view(is_private))
    , m_document_cookie_version_buffer(Core::create_shared_version_buffer())
    , m_view_id(s_view_count++)
{
    session().add_browsing_owner();
    all_views().set(m_view_id, this);
    // NB: A view starts out hidden.
    TabDiscarder::did_hide_a_tab();

    m_page_translation = make<PageTranslation>(*this);
    m_page_keeper = make<PageKeeper>(*this);

    m_tab_indicators.on_visibility_change = [this](TabIndicator indicator, bool visible) {
        if (indicator == TabIndicator::PlayingAudio)
            m_playing_audio_indicator_transitions.append(visible);
        if (indicator == TabIndicator::SharingDisplay && !visible)
            m_shared_display_sources.clear();
        if (on_tab_indicator_change)
            on_tab_indicator_change(indicator, visible);
    };
}

// NB: The destructor does this again, as a page can report things about itself until it is closed.
void ViewImplementation::leave_browser()
{
    ExtensionIdentity::view_will_close(*this);
    ExtensionTabs::view_will_close(*this);
    end_discard_request();
    ExtensionActions::view_will_close(*this);
    ExtensionMenus::view_will_close(*this);
    ExtensionOmnibox::view_will_close(*this);
    ExtensionWebNavigation::view_will_close(*this);
    stop_counting_as_owned_view();
    Application::the().view_will_be_destroyed(view_id());
    if (m_pending_screenshot_request_id.has_value())
        Application::the().cancel_screenshot(*m_pending_screenshot_request_id);
    Application::the().media_session_coordinator().remove_view(view_id());
    // The frontend may be torn down already, so clearing the ongoing navigation must not report a URL change to it, nor
    // cancelling the view's location requests or closing the view's page (which revokes its audio playback and capture)
    // a change in what the tab shows.
    on_url_change = nullptr;
    on_tab_indicator_change = nullptr;
    // Neither must the requests for credentials of the navigations that end with the view.
    on_request_authentication = nullptr;
    on_cancel_authentication_request = nullptr;
    on_page_cover_change = nullptr;
    m_authentication_requests.clear();
    m_shown_authentication_request.clear();
    m_page_cover_hold_of_the_shown_authentication_request = nullptr;
    // Closing the page ends its WebAuthn ceremonies, which must not reach for a prompt of the frontend either.
    on_request_passkey_choice = nullptr;
    on_request_security_key_prompt = nullptr;
    on_update_phone_prompt = nullptr;
    on_dismiss_passkey_prompt = nullptr;
    on_request_pin = nullptr;
    on_show_passkey_message = nullptr;
    // Nor does the frontend take back what the view asked it, as those requests went with it.
    on_cancel_permission_prompts = nullptr;
    on_cancel_paste_confirmation = nullptr;
    on_withdraw_display_capture_choice = nullptr;
    on_close_select_dropdown = nullptr;
    on_withdraw_dialog = nullptr;
    on_withdraw_color_picker = nullptr;
    on_withdraw_date_picker = nullptr;
    on_withdraw_file_picker = nullptr;
    TabPerformanceMonitor::forget_view(view_id());
    // Leave the views before the permission manager hears: a one-time grant that ends with this view has it revoke
    // location in every view that shows the site, and this one is on its way out.
    unregister_view();
    session().permission_manager->remove_view(view_id());
    // The sessions that end with this view close their clients, which can be views as well.
    Core::deferred_invoke([view_id = view_id()] {
        if (Application::is_initialized())
            Application::the().view_was_destroyed(view_id);
    });
    // NB: The view has left the views, so the sharing that ends with the tab is not shown on its way out.
    DisplayCaptureManager::the().tab_will_close(view_id());
    if (m_top_level_traversable)
        m_top_level_traversable->clear_ongoing_navigation();
    cancel_all_native_geolocation_requests();

    auto window_handle = move(m_window_handle);
    if (!window_handle.is_empty() && is_exposed_to_webdriver())
        Application::the().notify_webdriver_window_closed(window_handle);

    reset_spell_checking();

    if (m_page_host)
        m_page_host->remove_view(*this);

    // NB: WebDriver BiDi may activate another top-level traversable, which must not be this one that is going away.
    if (!window_handle.is_empty() && is_exposed_to_webdriver()) {
        if (auto* webdriver_bidi = WebDriverBiDi::the())
            webdriver_bidi->top_level_traversable_did_close(window_handle);
    }

    // Whoever waits for the view hears now that it is gone, rather than once its documents are unloaded.
    discard_webdriver_input_commands();
    end_requests_after_window_close();
    m_pending_close_preflight_requests.clear();
    if (m_top_level_traversable)
        m_top_level_traversable->drop_close_checks();
    revoke_weak_ptrs();
}

ViewImplementation::~ViewImplementation()
{
    leave_browser();

    if (m_top_level_traversable) {
        m_top_level_traversable->discard_pending_host();
        if (page().is_open())
            page().client().close_page_of_closed_tab(page().id());
        // NB: After closing the page, which can leave a page of another process hosting an iframe of the tab to represent
        //     the tab to a popup of the tab in that process.
        m_top_level_traversable->discard_representing_pages();
    }

    if (m_top_level_traversable)
        CanonicalTraversable::remove_from_user_agent_top_level_traversable_set(*m_top_level_traversable);
    session().remove_browsing_owner();
}

pid_t ViewImplementation::web_content_pid() const
{
    return page().client().pid();
}

CanonicalTraversable& ViewImplementation::traversable() const
{
    VERIFY(m_top_level_traversable);
    return *m_top_level_traversable;
}

void ViewImplementation::display_traversable(CanonicalTraversable& traversable, Web::HTML::VisibilityState system_visibility_state)
{
    VERIFY(!m_top_level_traversable);
    m_top_level_traversable = &traversable;
    traversable.set_view({}, *this);
    traversable.set_system_visibility_state(system_visibility_state);
    traversable.on_session_history_changed = [this] {
        notify_session_history_changed();
    };
    notify_session_history_changed();
    update_navigation_action_state();
}

WebContentPage& ViewImplementation::page() const
{
    auto page = traversable().display_page();
    VERIFY(page);
    return *page;
}

URL::URL ViewImplementation::url() const
{
    if (!m_top_level_traversable)
        return URL::about_blank();
    return m_top_level_traversable->active_document_url();
}

void ViewImplementation::did_update_url()
{
    // The source arrives as an about:srcdoc document, after the about:blank of a new tab; any other URL means the view
    // moved on before the source arrived.
    if (m_page_source_pending) {
        auto url = this->url();
        if (url.equals(URL::about_srcdoc(), URL::ExcludeFragment::Yes)) {
            m_page_source_document_state = traversable().session_history().current_entry().document_state->id;
            m_page_source_pending = false;
        } else if (url != URL::about_blank()) {
            m_page_source_pending = false;
        }
    }

    did_change_state();
    if (auto page = traversable().display_page(); page && page->routed_connection())
        page->routed_connection()->update_capture_permissions();
    update_displayed_url();
    if (is_extension_popup())
        Application::the().refresh_tab_list();
    ExtensionTabs::view_did_change(*this);
}

void ViewImplementation::request_permission_prompt(PermissionPromptRequest request, PermissionPromptCallback on_outcome)
{
    end_extension_discard();
    for (auto& pending : m_pending_permission_prompts) {
        if (pending.request.is_same_request_as(request)) {
            pending.waiters.append(move(on_outcome));
            release_held_permission_prompt_if_ready_for_testing();
            return;
        }
    }

    Vector<PermissionPromptCallback> waiters;
    waiters.append(move(on_outcome));
    m_pending_permission_prompts.append({ request, move(waiters) });

    // Tests have no user to ask: They get the answer a test set up, and "Allow while visiting the site" otherwise.
    if (Application::web_content_options().is_test_mode == IsTestMode::Yes) {
        auto outcome = Web::Permissions::PromptOutcome::AllowAlways;
        if (auto next = m_next_permission_prompt_outcomes_for_testing.take(request.name); next.has_value()) {
            if (next->held) {
                m_held_permission_prompt_for_testing = request;
                m_held_permission_prompt_outcome_for_testing = next->outcome;
                release_held_permission_prompt_if_ready_for_testing();
                return;
            }
            outcome = next->outcome;
        }
        // A prompt a test answers counts as having come up on screen.
        did_show_permission_prompt(request);
        settle_permission_prompt(request, outcome);
        return;
    }

    if (!on_request_permission) {
        settle_permission_prompt(request, Web::Permissions::PromptOutcome::Cancelled);
        return;
    }

    on_request_permission(request, [weak_this = make_weak_ptr(), request](Web::Permissions::PromptOutcome outcome) {
        if (auto* view = weak_this.ptr())
            view->settle_permission_prompt(request, outcome);
    });
}

void ViewImplementation::settle_permission_prompt(PermissionPromptRequest const& request, Web::Permissions::PromptOutcome outcome)
{
    auto index = m_pending_permission_prompts.find_first_index_if([&](auto const& pending) { return pending.request.is_same_request_as(request); });
    if (!index.has_value())
        return;

    auto pending = m_pending_permission_prompts.take(*index);
    for (auto& waiter : pending.waiters)
        waiter(outcome);
}

void ViewImplementation::ignore_pending_permission_prompts()
{
    auto pending_prompts = move(m_pending_permission_prompts);
    m_held_permission_prompt_for_testing.clear();
    m_held_permission_prompt_release_waiters_for_testing.clear();
    if (!pending_prompts.is_empty() && on_cancel_permission_prompts)
        on_cancel_permission_prompts();
    for (auto& pending : pending_prompts) {
        for (auto& waiter : pending.waiters)
            waiter(Web::Permissions::PromptOutcome::Ignored);
    }
}

void ViewImplementation::request_paste_confirmation(URL::Origin const& reading_origin, Function<void(bool)> on_answer)
{
    if (traversable().system_visibility_state() != Web::HTML::VisibilityState::Visible) {
        on_answer(false);
        return;
    }

    if (m_pending_paste_confirmation.has_value()) {
        if (!m_pending_paste_confirmation->reading_origin.is_same_origin(reading_origin)) {
            on_answer(false);
            return;
        }
        m_pending_paste_confirmation->waiters.append(move(on_answer));
        answer_paste_confirmation_if_ready_for_testing();
        return;
    }

    auto id = m_next_paste_confirmation_id++;
    m_pending_paste_confirmation = PendingPasteConfirmation { .id = id, .reading_origin = reading_origin, .waiters = {} };
    m_pending_paste_confirmation->waiters.append(move(on_answer));

    if (Application::web_content_options().is_test_mode == IsTestMode::Yes) {
        if (!m_paste_confirmation_answer_for_testing.has_value())
            settle_paste_confirmation(id, false);
        else
            answer_paste_confirmation_if_ready_for_testing();
        return;
    }

    if (!on_request_paste_confirmation) {
        settle_paste_confirmation(id, false);
        return;
    }

    on_request_paste_confirmation([weak_this = make_weak_ptr(), id](bool accepted) {
        if (auto* view = weak_this.ptr())
            view->settle_paste_confirmation(id, accepted);
    });
}

void ViewImplementation::settle_paste_confirmation(u64 id, bool accepted)
{
    if (!m_pending_paste_confirmation.has_value() || m_pending_paste_confirmation->id != id)
        return;

    auto pending = m_pending_paste_confirmation.release_value();
    for (auto& waiter : pending.waiters)
        waiter(accepted);
}

void ViewImplementation::cancel_paste_confirmation()
{
    if (!m_pending_paste_confirmation.has_value())
        return;

    auto id = m_pending_paste_confirmation->id;
    if (on_cancel_paste_confirmation)
        on_cancel_paste_confirmation();
    settle_paste_confirmation(id, false);
}

void ViewImplementation::set_paste_confirmation_answer_for_testing(bool paste, u32 reads)
{
    m_paste_confirmation_answer_for_testing = PasteConfirmationAnswerForTesting { .paste = paste, .reads = max(reads, 1u) };
    answer_paste_confirmation_if_ready_for_testing();
}

void ViewImplementation::answer_paste_confirmation_if_ready_for_testing()
{
    if (!m_pending_paste_confirmation.has_value() || !m_paste_confirmation_answer_for_testing.has_value())
        return;
    if (m_pending_paste_confirmation->waiters.size() < m_paste_confirmation_answer_for_testing->reads)
        return;
    auto answer = m_paste_confirmation_answer_for_testing.release_value();
    settle_paste_confirmation(m_pending_paste_confirmation->id, answer.paste);
}

void ViewImplementation::set_next_permission_prompt_outcome_for_testing(Web::Permissions::PermissionName name, Web::Permissions::PromptOutcome outcome, bool held)
{
    m_next_permission_prompt_outcomes_for_testing.set(name, { outcome, held });
}

void ViewImplementation::reset_permission_prompts_for_testing()
{
    m_next_permission_prompt_outcomes_for_testing.clear();
    m_held_permission_prompt_for_testing.clear();
    m_held_permission_prompt_release_waiters_for_testing.clear();
    m_capture_authorizer_for_testing.clear();
    m_sites_shown_capture_denied_notice.clear();
    m_capture_denied_notices_shown.clear();
    auto pending_prompts = move(m_pending_permission_prompts);
    for (auto& pending : pending_prompts) {
        for (auto& waiter : pending.waiters)
            waiter(Web::Permissions::PromptOutcome::Cancelled);
    }
}

void ViewImplementation::release_held_permission_prompt_for_testing(u32 waiters)
{
    m_held_permission_prompt_release_waiters_for_testing = waiters;
    release_held_permission_prompt_if_ready_for_testing();
}

void ViewImplementation::release_held_permission_prompt_if_ready_for_testing()
{
    if (!m_held_permission_prompt_for_testing.has_value() || !m_held_permission_prompt_release_waiters_for_testing.has_value())
        return;

    auto const& request = *m_held_permission_prompt_for_testing;
    auto pending = m_pending_permission_prompts.find_if([&](auto const& candidate) { return candidate.request.is_same_request_as(request); });
    if (pending == m_pending_permission_prompts.end() || pending->waiters.size() < *m_held_permission_prompt_release_waiters_for_testing)
        return;

    m_held_permission_prompt_release_waiters_for_testing.clear();
    auto held_request = m_held_permission_prompt_for_testing.release_value();
    did_show_permission_prompt(held_request);
    settle_permission_prompt(held_request, m_held_permission_prompt_outcome_for_testing);
}

Optional<URL::URL const&> ViewImplementation::browser_ui_load_url() const
{
    if (!m_browser_ui_load.has_value() || !m_top_level_traversable)
        return {};
    auto ongoing_navigation_id = m_top_level_traversable->ongoing_navigation_id();
    if (!ongoing_navigation_id.has_value() || *ongoing_navigation_id != m_browser_ui_load->navigation_id)
        return {};
    return m_browser_ui_load->url;
}

void ViewImplementation::did_change_ongoing_navigation(Badge<CanonicalNavigable>)
{
    if (browser_ui_load_url().has_value())
        m_browser_ui_load->has_begun = true;
    else if (m_browser_ui_load.has_value() && m_browser_ui_load->has_begun && m_browser_ui_load_timer)
        m_browser_ui_load_timer->stop();
    update_displayed_url();
}

void ViewImplementation::did_change_which_server_navigation_waits_for(Badge<NavigationLoader, NavigationParamsCreation>)
{
    if (!browser_ui_load_url().has_value())
        return;
    auto navigation = traversable().navigation_with_id(m_browser_ui_load->navigation_id);
    auto loader = navigation ? navigation->loader() : nullptr;
    auto awaited_url = loader ? loader->url_awaited_from_server() : Optional<URL::URL const&> {};
    auto const& shown_url = m_browser_ui_load->url;
    if (!awaited_url.has_value() || !(awaited_url->equals(shown_url, URL::ExcludeFragment::Yes) || awaited_url->origin().is_schemelessly_same_site(shown_url.origin()))) {
        start_browser_ui_load_timer();
        return;
    }
    if (m_browser_ui_load_timer)
        m_browser_ui_load_timer->stop();
    m_browser_ui_load->is_overdue = false;
    update_displayed_url();
}

void ViewImplementation::start_browser_ui_load_timer()
{
    static constexpr auto TIME_LIMIT = AK::Duration::from_seconds(2);

    if (m_browser_ui_load->show_pending_url == ShowPendingURL::No || m_browser_ui_load->is_overdue)
        return;
    if (!m_browser_ui_load_timer) {
        m_browser_ui_load_timer = Core::Timer::create_single_shot(TIME_LIMIT, [this] {
            m_browser_ui_load->is_overdue = true;
            stop_showing_overdue_load();
        });
    }
    // A redirect from one site to another doesn't give the load more time.
    if (!m_browser_ui_load_timer->is_active())
        m_browser_ui_load_timer->start();
}

void ViewImplementation::stop_showing_overdue_load()
{
    if (!m_browser_ui_load.has_value() || !m_browser_ui_load->is_overdue || !page_can_draw())
        return;
    update_displayed_url();
    // NB: The UI shows the URL that the user entered on its own, so it also has to hear of a URL that never changed here,
    //     as when the load hasn't begun yet.
    if (!m_browser_ui_load->has_begun && m_browser_ui_load->url != m_displayed_url && on_url_change)
        on_url_change(m_displayed_url);
}

void ViewImplementation::did_change_active_document(Badge<CanonicalTraversable>)
{
    m_page_translation->did_change_active_document();
    m_page_keeper->did_change_active_document();
    forget_inspected_element();
    // A prompt the document that asked has left behind goes unanswered: the user ignored it.
    ignore_pending_permission_prompts();
    cancel_paste_confirmation();
    report_permission_presence();
    m_permissions_requested_by_page.clear();
    // NB: Extensions hear of the new URL only together with the title and favicon that no longer are the old document's.
    ExtensionTabs::change_view(*this, [&] {
        m_document_discarded = false;
        // The next document inherits its host's zoom, even when the previous one had a zoom of its own.
        set_zoom_is_per_tab(false);
        set_document_title({});
        set_favicon({});
        did_update_url();
    });
    stop_showing_overdue_load();
    if (on_find_in_page)
        on_find_in_page(0, {});
}

// A Back or Forward press applies to the tab, so it goes on to the document that an earlier press led to.
void ViewImplementation::did_traverse_to_another_document(Badge<CanonicalTraversable>, Web::HTML::CrossProcessId previous_document_id)
{
    if (m_history_input_document_id == previous_document_id)
        m_history_input_document_id = traversable().active_document().id();
}

bool ViewImplementation::page_can_draw() const
{
    if (traversable().has_page_standing_in_for_lost_document())
        return false;
    return !traversable().active_document().is_initial_about_blank() || traversable().is_created_by_web_content();
}

void ViewImplementation::update_displayed_url()
{
    auto displayed_url = url();
    if (m_deferred_first_load.has_value() && !page_can_draw())
        displayed_url = *m_deferred_first_load;
    // NB: Until its document is replaced, a page can still draw whatever it wants, so the address bar keeps naming the page
    //     while a navigation that it started is pending.
    if (auto browser_ui_load_url = this->browser_ui_load_url(); browser_ui_load_url.has_value() && (!page_can_draw() || (m_browser_ui_load->show_pending_url == ShowPendingURL::Yes && !m_browser_ui_load->is_overdue)))
        displayed_url = *browser_ui_load_url;
    // NB: The page that the view shows is covered, so that it is not taken for the one that asks to sign in.
    if (m_url_of_the_navigation_that_covers_the_page.has_value())
        displayed_url = *m_url_of_the_navigation_that_covers_the_page;
    auto displayed_url_without_fragment_directive = displayed_url;
    if (auto const& raw_fragment = displayed_url_without_fragment_directive.fragment(); raw_fragment.has_value()) {
        if (auto position = raw_fragment->find(":~:"sv); position.has_value())
            displayed_url_without_fragment_directive.set_fragment(raw_fragment->substring_view(0, *position));
    }
    if (!m_text_fragment_indication_is_visible)
        displayed_url = displayed_url_without_fragment_directive;

    if (m_top_level_traversable) {
        auto const& current_entry = traversable().session_history().current_entry();
        if (current_entry.url == displayed_url_without_fragment_directive)
            displayed_url = display_url_for_session_history_entry(traversable().session_history().entry_descriptor(current_entry), m_text_fragment_indication_is_visible);
    }

    if (m_displayed_url == displayed_url)
        return;
    m_displayed_url = move(displayed_url);
    if (on_url_change)
        on_url_change(m_displayed_url);
}

void ViewImplementation::set_text_fragment_indication_visibility(Badge<WebContentPage>, bool visible)
{
    if (m_text_fragment_indication_is_visible == visible)
        return;
    m_text_fragment_indication_is_visible = visible;
    update_displayed_url();
}

void ViewImplementation::set_document_title(Utf16String title)
{
    // WebDriver distinguishes an empty title from one set to the URL, even if the tab label stays the same.
    m_has_document_title = !title.is_empty();
    set_title(m_has_document_title ? move(title) : Utf16String::from_utf8(url().serialize()));
}

void ViewImplementation::set_title(Utf16String title)
{
    if (m_title == title)
        return;

    m_title = move(title);
    Application::the().media_session_coordinator().set_fallback_title(view_id(), m_title.to_utf8());
    if (shows_background_activity())
        m_changed_title_while_hidden = true;

    if (on_title_change)
        on_title_change(m_title);
    ExtensionTabs::view_did_change(*this);
}

// A page sets its title and favicon as it starts up, often from script after it loaded, or once its favicon arrived.
// That is no work it does for the user in the background, so only what it changes after that counts.
static constexpr auto time_to_settle_after_loading = AK::Duration::from_seconds(60);

// Whether a change to the title or favicon shows the user what the page does while they don't look at it.
bool ViewImplementation::shows_background_activity() const
{
    if (!m_top_level_traversable || traversable().system_visibility_state() != Web::HTML::VisibilityState::Hidden)
        return false;
    return m_finished_loading_time.has_value() && MonotonicTime::now() - *m_finished_loading_time >= time_to_settle_after_loading;
}

static bool have_same_pixels(Gfx::Bitmap const* a, Gfx::Bitmap const* b)
{
    if (!a || !b)
        return a == b;
    if (a->size() != b->size() || a->format() != b->format() || a->pitch() != b->pitch())
        return false;
    return __builtin_memcmp(a->scanline_u8(0), b->scanline_u8(0), a->data_size()) == 0;
}

void ViewImplementation::set_favicon(Optional<Gfx::Bitmap const&> favicon, Optional<URL::URL const&> icon_url, Web::HTML::FaviconChangeCause cause)
{
    // NB: A page may set the favicon it already has again, which changes nothing the user sees. A favicon drawn again
    //     for another color scheme is not the page's doing either.
    auto const* new_favicon = favicon.has_value() ? &favicon.value() : nullptr;
    if (cause == Web::HTML::FaviconChangeCause::Page && shows_background_activity() && !have_same_pixels(m_favicon.ptr(), new_favicon))
        m_changed_favicon_while_hidden = true;
    m_favicon = new_favicon;
    m_encoded_resource_favicon.clear();
    if (!new_favicon)
        m_favicon_url.clear();
    else if (icon_url.has_value())
        m_favicon_url = *icon_url;
    if (on_favicon_change)
        on_favicon_change(favicon, icon_url);
    ExtensionTabs::view_did_change(*this);
}

ByteString ViewImplementation::favicon_url_for_extensions() const
{
    if (!m_favicon || !m_favicon_url.has_value())
        return {};
    if (m_favicon_url->scheme() != "resource"sv)
        return m_favicon_url->serialize().to_byte_string();

    // Extensions such as Tab Center Reborn display the icon in an <img>. They cannot load
    // a browser resource, so give them the pixels we already have for the tab strip. Encode
    // the small built-in icons once, only when an extension needs them.
    if (!m_encoded_resource_favicon.has_value()) {
        if (m_favicon->width() > 256 || m_favicon->height() > 256)
            return {};
        auto png = Gfx::PNGWriter::encode(*m_favicon);
        if (png.is_error())
            return {};
        auto data = encode_base64(png.value().bytes());
        if (data.is_error())
            return {};
        m_encoded_resource_favicon = ByteString::formatted("data:image/png;base64,{}", data.value());
    }
    return *m_encoded_resource_favicon;
}

// The tab is displayed in a process of its own, whose page starts from a document standing in for the entry of the
// document state given. The outgoing process keeps displaying the tab's document until the UI process has unloaded
// it there, before a document activates in the new page.
ViewImplementation::DidShowFrame ViewImplementation::server_did_paint(Badge<WebContentPage>, i32 bitmap_id, Gfx::IntSize size, Gfx::IntRect damage_rect, double device_pixel_ratio)
{
    auto [did_swap_bitmap, bitmap_id_to_release] = m_backing_stores->present(bitmap_id, size, device_pixel_ratio);

    dbgln_if(COMPOSITOR_DEBUG, "[Compositor] UI received presented bitmap {} for page {} size={}x{} did_swap={} front={}",
        bitmap_id, page().id(), size.width(), size.height(), did_swap_bitmap, m_backing_stores->front_bitmap_id());

    release_backing_store(bitmap_id_to_release);

    if (did_swap_bitmap)
        did_accept_presented_backing_store(bitmap_id, damage_rect);
    if (did_swap_bitmap && m_crash_state.has_value() && m_crash_state->recovery_started)
        set_crash_state({});
    if (did_swap_bitmap)
        TabPerformanceMonitor::did_present(view_id());

    if (did_swap_bitmap && on_ready_to_paint)
        on_ready_to_paint();
    return did_swap_bitmap ? DidShowFrame::Yes : DidShowFrame::No;
}

void ViewImplementation::server_did_present_frame_in_remote_layer(Badge<WebContentPage>, Gfx::IntSize size, Gfx::IntRect, double device_pixel_ratio)
{
    m_backing_stores->present_frame_shown_in_remote_layer(size, device_pixel_ratio);
    if (m_crash_state.has_value() && m_crash_state->recovery_started)
        set_crash_state({});
    TabPerformanceMonitor::did_present(view_id());
    did_present_frame_in_remote_layer(size, device_pixel_ratio);
}

Optional<Web::CompositorContextId> ViewImplementation::compositor_context_id_of_display_page() const
{
    if (!m_top_level_traversable)
        return {};
    auto display_page = m_top_level_traversable->display_page();
    if (!display_page)
        return {};
    return display_page->compositor_context_id();
}

void ViewImplementation::take_frame_snapshot(Function<void(Optional<Gfx::ShareableBitmap>)> callback)
{
    Application::the().take_frame_snapshot(page().compositor_context_id(), move(callback));
}

void ViewImplementation::set_scales_frames_to_fit(bool scales_frames_to_fit)
{
    if (m_scales_frames_to_fit == scales_frames_to_fit)
        return;

    m_scales_frames_to_fit = scales_frames_to_fit;
    if (has_traversable())
        Application::the().update_compositor_context_scales_frames_to_fit(page().compositor_context_id(), scales_frames_to_fit);
    if (m_page_host)
        m_page_host->fit_of_view_changed({}, *this);
}

void ViewImplementation::release_backing_store(i32 bitmap_id)
{
    page().release_presented_bitmap(bitmap_id);
}

void ViewImplementation::set_window_position(Gfx::IntPoint position)
{
    m_window_position = position;
    traversable().for_each_hosting_page([&](WebContentPage& page) {
        page.async_set_window_position(position.to_type<Web::DevicePixels>());
    });
}

void ViewImplementation::set_window_size(Gfx::IntSize size)
{
    m_window_size = size;
    traversable().for_each_hosting_page([&](WebContentPage& page) {
        page.async_set_window_size(size.to_type<Web::DevicePixels>());
    });
}

void ViewImplementation::set_system_visibility_state(Web::HTML::VisibilityState visibility_state)
{
    if (traversable().system_visibility_state() == visibility_state)
        return;

    traversable().set_system_visibility_state(visibility_state);
    Application::the().update_compositor_context_visibility(page().compositor_context_id(), visibility_state);
    report_permission_presence();

    if (visibility_state == Web::HTML::VisibilityState::Visible) {
        m_was_asked_to_close = false;
        m_hidden_since.clear();
        end_discard_request();
        ExtensionIdentity::view_did_become_visible(*this);
    } else {
        m_accessibility_press_requests.cancel_all();
        cancel_paste_confirmation();
        start_being_hidden();
    }
}

void ViewImplementation::start_being_hidden()
{
    m_hidden_since = MonotonicTime::now();
    TabDiscarder::did_hide_a_tab();
    m_changed_title_while_hidden = false;
    m_changed_favicon_while_hidden = false;
}

void ViewImplementation::set_current_tab_of_window(bool current_tab_of_window)
{
    auto became_current_tab_of_window = current_tab_of_window && !m_current_tab_of_window;
    m_current_tab_of_window = current_tab_of_window;
    if (became_current_tab_of_window)
        ExtensionTabs::view_did_become_active(*this);
    if (current_tab_of_window) {
        m_hidden_since.clear();
        end_discard_request();
        load_if_deferred();
    } else if (m_top_level_traversable && traversable().system_visibility_state() == Web::HTML::VisibilityState::Hidden && !m_hidden_since.has_value()) {
        start_being_hidden();
    }
}

// The user would notice that a tab stopped playing sound, so a tab that just did is likely to play more.
static constexpr auto time_silent_before_discarding = AK::Duration::from_seconds(60);

static constexpr DiscardBlockers discard_blocker_of(CaptureDevice device)
{
    switch (device) {
    case CaptureDevice::Microphone:
        return DiscardBlockers::CapturingAudio;
    case CaptureDevice::Camera:
        return DiscardBlockers::CapturingVideo;
    }
    VERIFY_NOT_REACHED();
}

void ViewImplementation::did_change_activity()
{
    if (!m_top_level_traversable)
        return;
    traversable().for_each_hosting_page([](WebContentPage& page) {
        page.client().did_change_activity();
    });
}

DiscardBlockers ViewImplementation::discard_blockers_of_activity(MonotonicTime now) const
{
    // A tab that the user hears, that listens to, watches or follows them, or that shares their screen, would stop doing
    // it.
    auto blockers = DiscardBlockers::None;
    if (is_playing_audio())
        blockers |= DiscardBlockers::PlayingAudio;
    else if (m_stopped_playing_audio_time.has_value() && now - *m_stopped_playing_audio_time < time_silent_before_discarding)
        blockers |= DiscardBlockers::RecentlyPlayedAudio;
    for (auto device : CAPTURE_DEVICES) {
        if (is_capturing(device))
            blockers |= discard_blocker_of(device);
    }
    if (m_tab_indicators.is_active(TabIndicator::UsingLocation))
        blockers |= DiscardBlockers::UsingLocation;
    if (is_sharing_display())
        blockers |= DiscardBlockers::SharingDisplay;

    // A view that this one owns, such as a Picture-in-Picture window, shows the user what the tab does.
    if (m_owned_view_count > 0) {
        for_each_view([&](ViewImplementation const& view) {
            if (view.m_owner_view_id == m_view_id && view.m_counts_as_owned_view)
                blockers |= view.shows_developer_tools() ? DiscardBlockers::DevToolsConnected : DiscardBlockers::OwnsAView;
            return IterationDecision::Continue;
        });
    }
    return blockers;
}

bool ViewImplementation::may_be_discarded(DiscardReason reason, AK::Duration minimum_time_hidden, MonotonicTime now) const
{
    if (m_discard_requested || !m_hidden_since.has_value() || now - *m_hidden_since < minimum_time_hidden)
        return false;
    return discard_blockers(reason, now) == DiscardBlockers::None;
}

// Both discard steps wait for history loads in every frame. The extension itself can be holding up the request
// for a document until its call to tabs.discard() returns.
static bool history_is_loading_a_document(CanonicalTraversable const& traversable)
{
    return traversable.for_each_in_inclusive_subtree([](CanonicalNavigable const& navigable) {
        return navigable.ongoing_navigation().has<OngoingTraversal>() ? IterationDecision::Break : IterationDecision::Continue;
    }) == IterationDecision::Break;
}

DiscardBlockers ViewImplementation::discard_blockers(DiscardReason reason, MonotonicTime now) const
{
    if (!m_top_level_traversable || (!supports_discarding() && reason != DiscardReason::Extension))
        return DiscardBlockers::NotATab;

    auto blockers = DiscardBlockers::None;
    // NB: The UI brings a discarded tab back from the session history it keeps for the tab, which it only keeps for the
    //     tabs that report it.
    if ((!m_reports_session_history && reason != DiscardReason::Extension) || is_discarded())
        blockers |= DiscardBlockers::NotRestorable;
    if (reason == DiscardReason::Extension) {
        // Other tabs in the group can still address this document through their WindowProxies.
        // A dialog can keep waiting for the user's answer even after the page has saved its state.
        auto group = traversable().active_browsing_context().group();
        auto const& hosted_state = traversable().hosted_state();
        auto is_closing = page().detached_close_pending() || (hosted_state.has_value() && hosted_state->is_closing);
        // The tab has yet to show what it was asked to load.
        auto is_navigating = traversable().is_checking_if_unloading_is_canceled() || traversable().has_uncommitted_navigation();
        if (!page().is_open() || is_closing || is_navigating || traversable().has_open_dialog() || (group && group->browsing_context_set().size() > 1))
            blockers |= DiscardBlockers::NotRestorable;
    }
    if (traversable().system_visibility_state() != Web::HTML::VisibilityState::Hidden)
        blockers |= DiscardBlockers::Visible;

    // The user keeps a pinned tab at hand, and sees a window's current tab whenever they look at the window.
    if (m_pinned)
        blockers |= DiscardBlockers::Pinned;
    if (m_current_tab_of_window)
        blockers |= DiscardBlockers::CurrentTabOfWindow;

    // NB: A tab that hasn't loaded yet has nothing to restore, and a crashed tab shows the user what happened to it.
    if (is_loading() || (reason == DiscardReason::Extension && history_is_loading_a_document(traversable())))
        blockers |= DiscardBlockers::Loading;
    if (m_crash_state.has_value())
        blockers |= DiscardBlockers::Crashed;

    // NB: The user who asks to unload the tab stops what it does on purpose.
    if (reason != DiscardReason::UserRequest) {
        if (!m_auto_discardable && reason != DiscardReason::Extension)
            blockers |= DiscardBlockers::KeptByExtension;
        blockers |= discard_blockers_of_activity(now);
    }
    if (m_devtools_connected)
        blockers |= DiscardBlockers::DevToolsConnected;

    // The user would lose what they typed, as nothing brings it back when the tab is loaded again.
    // NB: Many pages listen for beforeunload whether or not they hold anything the user would lose, so that says
    //     little about whether the tab can be unloaded.
    if (had_user_edits())
        blockers |= DiscardBlockers::UserEdits;

    // A permission prompt would go away unanswered.
    if (!m_pending_permission_prompts.is_empty())
        blockers |= DiscardBlockers::AwaitingPermissionPrompt;

    if (reason == DiscardReason::Inactivity) {
        // A tab that changes what it shows in the tab strip, such as the count of unread messages in its title, does
        // work for the user in the background. So does one that may show them notifications.
        if (m_changed_title_while_hidden)
            blockers |= DiscardBlockers::ChangedTitleWhileHidden;
        if (m_changed_favicon_while_hidden)
            blockers |= DiscardBlockers::ChangedFaviconWhileHidden;
        if (auto origin = permission_origin(); !origin.is_opaque()) {
            if (session().permission_manager->site_permission(Web::Permissions::PermissionName::Notifications, origin).effective_state == Web::Permissions::EffectiveState::Granted)
                blockers |= DiscardBlockers::MayShowNotifications;
        } else {
            // NB: A file: page's grant goes away with the page, so it would not even come back with the tab.
            traversable().for_each_hosting_page([&](WebContentPage& page) {
                if (page.hosts_a_local_file_document_that_may_use(Web::Permissions::PermissionName::Notifications))
                    blockers |= DiscardBlockers::MayShowNotifications;
            });
        }
    }
    return blockers;
}

// The user and the automatic discarder can unload even an unresponsive tab, so give its pages a second to save.
static constexpr auto time_to_save_session_history_entry_states = AK::Duration::from_seconds(1);

// An extension needs the latest state. A busy history queue can take longer than a second to drain, and a page
// can answer IPC without running history tasks while it waits for a synchronous request.
static constexpr auto extension_discard_timeout = AK::Duration::from_seconds(30);

// NB: A process may host pages of several tabs, such as tabs of one origin, or the cross-site frames of one site in
//     several tabs. A page of another tab, even one only representing a frame, keeps the process alive.
void ViewImplementation::for_each_process_that_discarding_ends(Function<void(WebContentClient&)> const& callback) const
{
    if (!m_top_level_traversable)
        return;

    HashTable<WebContentClient*> clients;
    traversable().for_each_hosting_page([&](WebContentPage& page) {
        clients.set(&page.client());
    });
    for (auto* client : clients) {
        auto hosts_only_this_view = true;
        client->for_each_page([&](WebContentPage& other_page) {
            if (other_page.has_traversable() && &other_page.traversable() == &traversable())
                return IterationDecision::Continue;
            hosts_only_this_view = false;
            return IterationDecision::Break;
        });
        if (hosts_only_this_view)
            callback(*client);
    }
}

bool ViewImplementation::discarding_ends_a_process() const
{
    auto ends_a_process = false;
    for_each_process_that_discarding_ends([&](WebContentClient&) {
        ends_a_process = true;
    });
    return ends_a_process;
}

// NB: The current tab of a window is unloaded once the UI has selected another tab, so it may be unloaded too.
Optional<Vector<u64>> ViewImplementation::other_tabs_to_unload_by_user(MonotonicTime now) const
{
    auto own_blockers = discard_blockers(DiscardReason::UserRequest, now);
    if (m_current_tab_of_window)
        own_blockers &= ~(DiscardBlockers::Visible | DiscardBlockers::CurrentTabOfWindow);
    if (own_blockers != DiscardBlockers::None)
        return {};

    // NB: A process may also host the cross-site frames of several tabs, which says nothing about whether the tabs
    //     show the same site, so the tabs unloaded along are those whose top-level document the process hosts.
    auto page = traversable().page_hosting(traversable());
    if (!page)
        return {};
    auto& client = page->client();

    Vector<ViewImplementation&> tabs;
    auto process_is_kept = false;
    for_each_view([&](ViewImplementation& view) {
        if (&view == this || !view.m_top_level_traversable)
            return IterationDecision::Continue;
        auto other_page = view.traversable().page_hosting(view.traversable());
        if (!other_page || &other_page->client() != &client)
            return IterationDecision::Continue;
        if (view.discard_blockers(DiscardReason::UserRequest, now) != DiscardBlockers::None) {
            process_is_kept = true;
            return IterationDecision::Break;
        }
        tabs.append(view);
        return IterationDecision::Continue;
    });
    if (process_is_kept)
        return {};

    // Any other page of the process, such as a frame of another tab, keeps the process too, so unloading frees nothing.
    auto is_unloaded = [&](CanonicalTraversable const& other_traversable) {
        return &other_traversable == &traversable() || any_of(tabs, [&](auto const& tab) { return &tab.traversable() == &other_traversable; });
    };
    client.for_each_page([&](WebContentPage& other_page) {
        if (other_page.has_traversable() && is_unloaded(other_page.traversable()))
            return IterationDecision::Continue;
        process_is_kept = true;
        return IterationDecision::Break;
    });
    if (process_is_kept)
        return {};

    Vector<u64> view_ids;
    for (auto const& tab : tabs)
        view_ids.append(tab.view_id());
    return view_ids;
}

// NB: The UI has hidden this tab before it asks, by selecting a tab of another process, so it is discarded like any
//     other.
void ViewImplementation::unload_by_user()
{
    auto other_view_ids = other_tabs_to_unload_by_user(MonotonicTime::now());
    if (!other_view_ids.has_value())
        return;
    request_discard(DiscardReason::UserRequest);
    for (auto view_id : *other_view_ids) {
        if (auto view = find_view_by_id(view_id); view.has_value())
            view->request_discard(DiscardReason::UserRequest);
    }
}

void ViewImplementation::discard_for_extension(Function<void()> on_complete)
{
    if (m_discard_requested || !url().scheme().is_one_of("http"sv, "https"sv) || discard_blockers(DiscardReason::Extension, MonotonicTime::now()) != DiscardBlockers::None)
        return on_complete();
    m_on_extension_discard_complete = move(on_complete);
    request_discard(DiscardReason::Extension);
}

void ViewImplementation::end_discard_request()
{
    ++m_discard_generation;
    if (m_discard_timer)
        m_discard_timer->stop();
    m_discard_requested = false;
    m_documents_to_discard.clear();
    if (auto on_complete = move(m_on_extension_discard_complete))
        on_complete();
}

// A traversal or a close waits in the history queue, and would find the page gone if the discard got there first.
void ViewImplementation::end_extension_discard()
{
    if (m_on_extension_discard_complete)
        end_discard_request();
}

void ViewImplementation::request_discard(DiscardReason reason)
{
    // A user request can supersede an extension's request while its pages are saving or the UI is deciding.
    if (m_discard_requested)
        end_discard_request();
    m_discard_requested = true;
    m_discard_reason = reason;
    ++m_discard_generation;

    auto timeout = reason == DiscardReason::Extension ? extension_discard_timeout : time_to_save_session_history_entry_states;
    if (!m_discard_timer) {
        m_discard_timer = Core::Timer::create_single_shot(timeout, [this] {
            if (m_discard_reason == DiscardReason::Extension)
                return did_decline_discard(m_discard_generation);
            finish_discard_request();
        });
    }
    m_discard_timer->restart(timeout);

    if (reason == DiscardReason::Extension) {
        m_documents_to_discard = traversable().active_document_ids();
        // The extension keeps the view, so the UI can give its answer before we take
        // the snapshot. A hidden page can still scroll itself while the UI decides.
        if (supports_discarding())
            return did_request_discard(m_discard_generation);
        if (Application::web_content_options().is_test_mode == IsTestMode::Yes && ExtensionTabs::request_discard_for_testing(*this, m_discard_generation))
            return;
    }
    save_history_for_discard();
}

void ViewImplementation::save_history_for_discard()
{
    // Keep one outstanding until all the saves have been started, even if a page answers synchronously.
    m_pending_history_saves = 1;
    m_history_save_failed = false;
    auto saved = [weak_this = make_weak_ptr(), generation = m_discard_generation](bool success) {
        if (!weak_this || generation != weak_this->m_discard_generation)
            return;
        if (!success)
            weak_this->m_history_save_failed = true;
        if (!--weak_this->m_pending_history_saves)
            weak_this->did_save_history_for_discard();
    };
    traversable().for_each_hosting_page([&](WebContentPage& page) {
        if (m_discard_reason == DiscardReason::Extension && &page == &this->page())
            return;
        ++m_pending_history_saves;
        auto on_reply = [saved](IPC::ReplyOr<void> reply) { saved(!reply.is_error()); };
        if (m_discard_reason == DiscardReason::Extension)
            page.async_save_session_history_entry_states(page.history_requests().track(move(on_reply)));
        else
            page.async_save_session_history_entry_states(move(on_reply));
    });
    saved(true);
}

void ViewImplementation::did_save_history_for_discard()
{
    if (!m_discard_requested)
        return;
    if (m_discard_reason != DiscardReason::Extension || m_history_save_failed)
        return finish_discard_request();

    // An extension discard keeps the traversable. Let earlier history changes finish before taking the top-level
    // viewport snapshot, so a reload never waits for a reply from a discarded page.
    run_after_queued_history_steps_of_discard([this] {
        auto on_reply = [weak_this = make_weak_ptr(), generation = m_discard_generation](IPC::ReplyOr<void> reply) {
            if (!weak_this || generation != weak_this->m_discard_generation)
                return;
            if (reply.is_error()) {
                weak_this->m_history_save_failed = true;
                return weak_this->finish_discard_request();
            }
            // The page can go on changing its history until it's closed, so close it from the queue: The changes made
            // before the snapshot are done by then, and the queue drops the later ones, as their page is gone.
            weak_this->run_after_queued_history_steps_of_discard([view = weak_this.ptr()] { view->finish_discard_request(); });
        };
        page().async_save_session_history_entry_states(page().history_requests().track(move(on_reply)));
    });
}

// A tab never ends the history steps that wait for its page once that is gone, so what closes the page comes after them.
void ViewImplementation::run_after_queued_history_steps(Function<void()> steps)
{
    traversable().append_history_queue_steps([weak_this = make_weak_ptr(), steps = move(steps)](NonnullRefPtr<Core::Promise<Empty>> promise) mutable {
        // The step ahead can still be on the stack, called by the page that is closed.
        Core::deferred_invoke([weak_this = move(weak_this), steps = move(steps), promise = move(promise)] {
            if (weak_this)
                steps();
            promise->resolve({});
        });
    });
}

void ViewImplementation::run_after_queued_history_steps_of_discard(Function<void()> steps)
{
    run_after_queued_history_steps([this, generation = m_discard_generation, steps = move(steps)] {
        if (generation == m_discard_generation)
            steps();
    });
}

// NB: The UI keeps the tab for something that only it knows of, which may take a while to end. The tab is asked about
//     again once it was hidden as long again, so that the UI isn't asked about it at each check meanwhile.
void ViewImplementation::did_decline_discard(u64 generation)
{
    if (!m_discard_requested || generation != m_discard_generation)
        return;
    end_discard_request();
    // NB: A tab the user asked to unload was not asked about by the TabDiscarder, which may still ask about it as usual.
    if (m_hidden_since.has_value() && m_discard_reason != DiscardReason::UserRequest) {
        m_hidden_since = MonotonicTime::now();
        TabDiscarder::did_hide_a_tab();
    }
}

void ViewImplementation::finish_discard_request()
{
    if (m_discard_timer)
        m_discard_timer->stop();
    // Invalidate outstanding save replies and any pending history queue step.
    ++m_discard_generation;

    // NB: The user may have come back to the tab in the meantime.
    if (!m_discard_requested || traversable().system_visibility_state() != Web::HTML::VisibilityState::Hidden)
        return;

    if (m_discard_reason != DiscardReason::Extension)
        return did_request_discard(m_discard_generation);

    if (m_history_save_failed)
        return did_decline_discard(m_discard_generation);
    (void)commit_discard();
}

// One-time grants last only while some view shows their site, so each view tells the permission manager what it shows.
void ViewImplementation::report_permission_presence()
{
    if (!m_top_level_traversable)
        return;
    auto visible = traversable().system_visibility_state() == Web::HTML::VisibilityState::Visible;
    session().permission_manager->set_view_presence(view_id(), permission_origin(), visible);
}

// NB: The Hub may have asked the UI to discard the tab before the UI learned of the pin, which the UI then declined. The
//     tab is asked about again once it is unpinned.
void ViewImplementation::set_pinned(bool pinned)
{
    m_pinned = pinned;
    if (pinned && m_discard_requested) {
        end_discard_request();
        TabDiscarder::did_hide_a_tab();
    }
    ExtensionTabs::view_did_change(*this);
}

void ViewImplementation::set_auto_discardable(bool auto_discardable)
{
    if (m_auto_discardable == auto_discardable)
        return;
    m_auto_discardable = auto_discardable;
    ExtensionTabs::view_did_change(*this);
}

URL::Origin ViewImplementation::permission_origin() const
{
    if (m_top_level_traversable) {
        if (auto origin = traversable().active_document().top_level_origin(); origin.has_value())
            return origin.release_value();
    }
    return url().origin();
}

void ViewImplementation::set_presents_from_cpu_memory(bool presents_from_cpu_memory)
{
    if (m_presents_from_cpu_memory == presents_from_cpu_memory)
        return;

    m_presents_from_cpu_memory = presents_from_cpu_memory;
    Application::the().update_compositor_context_presents_from_cpu_memory(page().compositor_context_id(), presents_from_cpu_memory);
}

void ViewImplementation::set_has_system_focus(bool has_system_focus)
{
    traversable().set_has_system_focus(has_system_focus, {});
}

// windows.create() can give the initial tabs the same window.close() behavior as window.open().
// Mark both the traversable that the Hub replicates and its current renderer before the first load.
void ViewImplementation::allow_scripts_to_close()
{
    traversable().set_is_created_by_web_content(true);
    page().async_set_top_level_traversable_is_closable_by_script(true);
}

void ViewImplementation::defer_first_load(URL::URL const& url, String const& title)
{
    // A new tab can be the first tab of a new window, in which case it is already selected.
    if (is_current_tab_of_window() && Application::the().ui_places_tabs_in_windows()) {
        load_for_extension(url);
        return;
    }
    // Keep the destination separate from the URL of the actual initial empty document.
    m_deferred_first_load = url;
    update_displayed_url();
    set_title(Utf16String::from_utf8(title));
}

void ViewImplementation::load_if_deferred()
{
    if (m_deferred_first_load.has_value()) {
        load_for_extension(*m_deferred_first_load);
        return;
    }
    if (!m_document_discarded || is_loading() || m_waiting_to_restore_discarded_document)
        return;

    // Let a queued Back or Forward load its target first. If it has no target,
    // the selected tab still needs its discarded document restored. Repeated
    // selection notifications must all wait for the same turn in the queue.
    if (traversable().has_pending_history_steps()) {
        m_waiting_to_restore_discarded_document = true;
        traversable().append_history_queue_steps([weak_this = make_weak_ptr()](NonnullRefPtr<Core::Promise<Empty>> promise) {
            promise->resolve({});
            if (!weak_this)
                return;
            weak_this->m_waiting_to_restore_discarded_document = false;
            if (weak_this->is_current_tab_of_window() || !Application::the().ui_places_tabs_in_windows())
                weak_this->load_if_deferred();
        });
        return;
    }

    if (!prepare_for_navigation())
        return;
    m_history_visit_transition_for_next_load = HistoryVisitTransition::Restore;
    set_loading_state(true);
    traversable().reload(BypassCache::No);
}

void ViewImplementation::load_from_browser_ui(URL::URL const& url, Web::Bindings::NavigationHistoryBehavior history_handling)
{
    auto page_url = Application::extension_registry().resolve_new_tab_page_url(is_private(), url);
    load(traversable().prepare_navigation(page_url, {}, history_handling), WebContentPage::BrowserUI {});
}

void ViewImplementation::load_for_extension(URL::URL const& url, Web::Bindings::NavigationHistoryBehavior history_handling)
{
    // NB: An extension can load a URL that a page gave it.
    load(traversable().prepare_navigation(url, {}, history_handling), WebContentPage::BrowserUI {}, ShowPendingURL::No);
}

// A navigation a page asked the browser's UI to start for it — a link opened with a middle-click, e.g. — whose
// source is still that page.
void ViewImplementation::load(WebContentPage::NavigationFromPage navigation)
{
    load(move(navigation.descriptor), move(navigation.source));
}

void ViewImplementation::load(Web::HTML::PreparedNavigationDescriptor navigation, WebContentPage::NavigationInitiator initiator)
{
    auto show_pending_url = initiator.has<WebContentPage::SourceOfNavigation>() ? ShowPendingURL::No : ShowPendingURL::Yes;
    load(move(navigation), move(initiator), show_pending_url);
}

// A navigation to another URL supersedes the deferred one without requesting it.
void ViewImplementation::clear_deferred_first_load()
{
    if (!m_deferred_first_load.has_value())
        return;
    m_deferred_first_load.clear();
    ExtensionTabs::view_did_change(*this);
}

void ViewImplementation::load(Web::HTML::PreparedNavigationDescriptor navigation, WebContentPage::NavigationInitiator initiator, ShowPendingURL show_pending_url)
{
    // AD-HOC: See is_url_too_long_to_navigate_to(). The navigation only fails, and the view stays as it is.
    if (!WebContentPage::may_navigate_to(initiator, navigation.url) || Web::HTML::is_url_too_long_to_navigate_to(navigation.url)) {
        traversable().begin_navigation(move(navigation), move(initiator));
        return;
    }

    if (on_before_browser_initiated_navigation)
        on_before_browser_initiated_navigation();

    clear_deferred_first_load();
    if (!ensure_page_to_load_in()) {
        if (auto* webdriver_bidi = WebDriverBiDi::the())
            webdriver_bidi->navigation_failed(traversable(), { .id = navigation.navigation_id, .status = WebDriverBiDi::NavigationStatusType::Canceled, .url = navigation.url });
        return;
    }
    m_last_stopped_navigation.clear();
    if (navigation.url.scheme() != "javascript"sv) {
        prepare_for_navigation_after_crash(navigation, initiator, show_pending_url);
        if (navigation.url.fragment().has_value() && navigation.url.fragment()->contains(":~:"sv))
            m_text_fragment_indication_is_visible = true;
        auto replaces_shown_url = show_pending_url == ShowPendingURL::No && m_browser_ui_load.has_value()
            && m_browser_ui_load->show_pending_url == ShowPendingURL::Yes && !m_browser_ui_load->has_begun && page_can_draw();
        if (replaces_shown_url && on_url_change)
            on_url_change(m_displayed_url);
        m_browser_ui_load = BrowserUILoad { navigation.navigation_id, navigation.url, show_pending_url };
        if (m_browser_ui_load_timer)
            m_browser_ui_load_timer->stop();
        start_browser_ui_load_timer();
    }
    leave_paused_page();
    traversable().begin_navigation(move(navigation), move(initiator));
    if (traversable().has_uncommitted_navigation())
        set_loading_state(true);
    else
        m_is_leaving_paused_page = false;
    dump_session_history("load"sv);
}

Optional<ViewImplementation&> ViewImplementation::open_blank_new_tab_for_extension(Web::HTML::ActivateTab activate_tab, IsPrivate is_private)
{
    // NB: A background page is in no window, so the tabs it opens go to the active one, unless that is private. A tab
    //     opens next to this view only if it is as private, and a private tab opens only next to a private view.
    auto const* related_view = is_extension_background_page() || is_private != m_is_private ? nullptr : this;
    if (related_view || is_private == IsPrivate::No) {
        if (auto view = Application::the().open_blank_new_tab(activate_tab, related_view, related_view ? Application::MayBePrivate::Yes : Application::MayBePrivate::No); view.has_value())
            return view;
    }
    if (auto* view = create_view_for_new_tab_or_window(is_private))
        return *view;
    return {};
}

void ViewImplementation::open_url_in_new_tab(URL::URL const& url, Web::HTML::ActivateTab activate_tab)
{
    if (auto* view = create_view_for_new_tab_or_window(is_private())) {
        view->load_from_browser_ui(url);
        return;
    }

    Application::the().open_url_in_new_tab(url, activate_tab, this);
}

void ViewImplementation::open_navigation_in_new_tab(WebContentPage::NavigationFromPage navigation, Web::HTML::ActivateTab activate_tab)
{
    if (!WebContentPage::may_navigate_to(navigation.source, navigation.descriptor.url))
        return;
    if (!is_url_handled_internally(navigation.descriptor.url)) {
        handle_external_url_from_user_input(navigation.descriptor.url);
        return;
    }

    if (auto* view = create_view_for_new_tab_or_window(is_private())) {
        view->load(move(navigation));
        return;
    }

    Application::the().open_navigation_in_new_tab(move(navigation), activate_tab, this);
}

void ViewImplementation::open_navigation_in_new_window(WebContentPage::NavigationFromPage navigation, IsPrivate is_private)
{
    if (!WebContentPage::may_navigate_to(navigation.source, navigation.descriptor.url))
        return;
    if (!is_url_handled_internally(navigation.descriptor.url)) {
        handle_external_url_from_user_input(navigation.descriptor.url);
        return;
    }

    if (auto* view = create_view_for_new_tab_or_window(is_private)) {
        view->load(move(navigation));
        return;
    }

    Application::the().open_navigation_in_new_window(move(navigation), is_private);
}

void ViewImplementation::open_url_in_new_window(URL::URL const& url, IsPrivate is_private)
{
    if (auto* view = create_view_for_new_tab_or_window(is_private)) {
        view->load_from_browser_ui(url);
        return;
    }

    Application::the().open_url_in_new_window(url, is_private);
}

void ViewImplementation::load_html(StringView html)
{
    if (on_before_browser_initiated_navigation)
        on_before_browser_initiated_navigation();

    if (!prepare_for_navigation())
        return;
    m_last_stopped_navigation.clear();
    traversable().navigate(URL::about_srcdoc(), Utf16String::from_utf8(html));
    if (traversable().has_uncommitted_navigation())
        set_loading_state(true);
}

void ViewImplementation::did_request_certificate_warning(Badge<WebContentPage>, Web::HTML::CrossProcessId document_state_id)
{
    if (!Application::settings().config_variable_as_bool(ConfigVariableID::OfferToTrustSelfSignedCertificates))
        return;

    // Only the error page the view still displays may ask, and not once another navigation has started.
    if (traversable().has_uncommitted_navigation() || traversable().session_history().current_entry().document_state->id != document_state_id)
        return;

    auto url = traversable().session_history().current_entry().url;
    if (!url.host().has_value())
        return;

    // Snapshot the rejected certificate so trusting it cannot trust a later rejection for the same host.
    auto rejection = RequestServerManager::the().rejected_certificate(session(), url);
    if (!rejection.has_value())
        return;

    // Use RequestServer's errors so a page cannot bypass the certificate trust settings.
    if (!Requests::is_only_self_signed(rejection->certificate.errors) && !Application::settings().config_variable_as_bool(ConfigVariableID::OfferToTrustInvalidCertificates))
        return;

    // Declining reloads the error page; suppress its repeated warning request.
    if (auto declined = exchange(m_declined_certificate, {}); declined == rejection->certificate)
        return;

    CertificateWarning warning { .url = url, .certificate = move(rejection->certificate), .form_submission = {}, .form_initiator_origin = URL::Origin::create_opaque(), .form_is_not_resent = false };

    // Preserve the form for resubmission before replacing the error page's history entry.
    auto const& document_state = *traversable().session_history().current_entry().document_state;
    if (auto const* form_submission = document_state.resource.get_pointer<Web::HTML::POSTResource>()) {
        auto const& initiator = document_state.initiator;
        if (initiator.has_value() && !initiator->origin.is_opaque() && initiator->origin.is_same_site(url.origin())) {
            warning.form_submission = *form_submission;
            warning.form_initiator_origin = initiator->origin;
        } else {
            warning.form_is_not_resent = true;
        }
    }

    m_certificate_warning = move(warning);
    load(traversable().prepare_navigation(URL::about_certificate(), {}, Web::Bindings::NavigationHistoryBehavior::Replace), WebContentPage::UserAgent {});
}

void ViewImplementation::answer_certificate_warning(Badge<CertificateUI>, URL::URL const& url, StringView fingerprint, bool trust)
{
    // Apply the answer only to the warning the user reviewed.
    if (!m_certificate_warning.has_value() || m_certificate_warning->url != url || m_certificate_warning->certificate.fingerprint != fingerprint)
        return;
    auto warning = exchange(m_certificate_warning, {});

    if (!trust) {
        // NB: Never send the form to a server whose certificate the user declined.
        m_declined_certificate = warning->certificate;
        load(traversable().prepare_navigation(warning->url, {}, Web::Bindings::NavigationHistoryBehavior::Replace), WebContentPage::UserAgent {});
        return;
    }

    RequestServerManager::the().trust_certificate(session(), warning->certificate);

    if (!warning->form_submission.has_value()) {
        load(traversable().prepare_navigation(warning->url, {}, Web::Bindings::NavigationHistoryBehavior::Replace), WebContentPage::UserAgent {});
        return;
    }

    auto navigation = traversable().prepare_navigation(warning->url, warning->form_submission.release_value(), Web::Bindings::NavigationHistoryBehavior::Replace);
    navigation.csp_navigation_type = Web::ContentSecurityPolicy::Directives::NavigationType::FormSubmission;
    navigation.initiator_origin_snapshot = move(warning->form_initiator_origin);
    load(move(navigation), WebContentPage::UserAgent {});
}

void ViewImplementation::run_command_for_document(Web::HTML::CrossProcessId document_id, DocumentCommand command)
{
    if (!shows_document(document_id))
        return;

    auto edit = [&](auto run) {
        if (accepts_input())
            run(id_of_focused_document());
    };
    switch (command) {
    case DocumentCommand::Reload:
        reload(BypassCache::No, document_id);
        return;
    case DocumentCommand::ReloadBypassingCache:
        reload(BypassCache::Yes, document_id);
        return;
    case DocumentCommand::ZoomIn:
        zoom_in();
        return;
    case DocumentCommand::ZoomOut:
        zoom_out();
        return;
    case DocumentCommand::ResetZoom:
        reset_zoom();
        return;
    case DocumentCommand::ViewSource:
        get_source();
        return;
    case DocumentCommand::Undo:
        edit([&](auto document) { undo(document); });
        return;
    case DocumentCommand::Redo:
        edit([&](auto document) { redo(document); });
        return;
    case DocumentCommand::CopySelection:
        edit([&](auto document) { copy_selection(document); });
        return;
    case DocumentCommand::CutSelection:
        edit([&](auto document) { cut_selection(document); });
        return;
    case DocumentCommand::Paste:
        edit([&](auto document) { paste_from_clipboard(Web::Clipboard::PasteMode::AllMimeTypes, document); });
        return;
    case DocumentCommand::PasteAndMatchStyle:
        edit([&](auto document) { paste_from_clipboard(Web::Clipboard::PasteMode::PlainTextOnly, document); });
        return;
    case DocumentCommand::SelectAll:
        edit([&](auto document) { select_all(document); });
        return;
    }
    VERIFY_NOT_REACHED();
}

void ViewImplementation::reload(BypassCache bypass_cache, Optional<Web::HTML::CrossProcessId> only_document)
{
    if (m_deferred_first_load.has_value()) {
        load_if_deferred();
        return;
    }
    handle_lost_web_content_process();
    m_history_visit_transition_for_next_load = HistoryVisitTransition::Reload;

    // A load stopped before its document was activated is loaded again, rather than the document it was to replace.
    if (m_last_stopped_navigation.has_value()) {
        retry_navigation(m_last_stopped_navigation.release_value(), Web::Bindings::NavigationHistoryBehavior::Replace);
        return;
    }

    if (m_crash_state.has_value() && m_crash_state->navigation_to_retry.has_value()) {
        // The crash screen offers this again if there's no process to load it in.
        retry_navigation(NavigationToRetry { *m_crash_state->navigation_to_retry }, Web::Bindings::NavigationHistoryBehavior::Auto);
        return;
    }

    if (m_certificate_warning.has_value() && url().equals(URL::about_certificate(), URL::ExcludeFragment::Yes)) {
        auto const& settings = Application::settings();
        auto const& warning = *m_certificate_warning;
        if (!settings.config_variable_as_bool(ConfigVariableID::OfferToTrustSelfSignedCertificates)
            || (!Requests::is_only_self_signed(warning.certificate.errors) && !settings.config_variable_as_bool(ConfigVariableID::OfferToTrustInvalidCertificates))) {
            load(traversable().prepare_navigation(warning.url, {}, Web::Bindings::NavigationHistoryBehavior::Replace), WebContentPage::UserAgent {});
            return;
        }
    }

    if (auto id = exchange(m_error_document_to_retry_after_certificate_settings_change, {}); id.has_value()) {
        auto const& entry = traversable().session_history().current_entry();
        if (entry.document_state->id == *id && !entry.document_state->resource.has<Web::HTML::POSTResource>()) {
            load(traversable().prepare_navigation(entry.url, {}, Web::Bindings::NavigationHistoryBehavior::Replace), WebContentPage::UserAgent {});
            return;
        }
    }

    if (on_before_browser_initiated_navigation)
        on_before_browser_initiated_navigation();

    if (!prepare_for_navigation())
        return;
    set_loading_state(true);
    if (m_crash_state.has_value()) {
        recover_current_session_history_entry_with_history_operation();
        return;
    }

    leave_paused_page();
    traversable().reload(bypass_cache, {}, only_document);
    update_navigation_action_state();
    dump_session_history("reload-mark-current-entry-reload-pending"sv);
}

void ViewImplementation::reload_for_webdriver_bidi(BypassCache bypass_cache, Utf16String navigation_id)
{
    m_history_visit_transition_for_next_load = HistoryVisitTransition::Reload;
    if (on_before_browser_initiated_navigation)
        on_before_browser_initiated_navigation();

    // NB: BiDi reloads the active document, rather than retrying a stopped or failed navigation.
    m_last_stopped_navigation.clear();
    if (!prepare_for_navigation()) {
        if (auto* webdriver_bidi = WebDriverBiDi::the())
            webdriver_bidi->reload_did_not_apply(traversable(), navigation_id);
        return;
    }
    set_loading_state(true);
    leave_paused_page();
    traversable().reload(bypass_cache, move(navigation_id));
    update_navigation_action_state();
    dump_session_history("reload-mark-current-entry-reload-pending"sv);
}

void ViewImplementation::stop_loading()
{
    if (!m_is_loading)
        return;
    // Only a stopped navigation that never activated its document needs reissuing on reload; a stopped
    // active-document load reloads through the session history. A navigation a history operation is finalizing is
    // not stopped, and activates its document.
    auto navigation = traversable().uncommitted_navigation();
    m_last_stopped_navigation = navigation ? navigation_to_retry_for(*navigation) : Optional<NavigationToRetry> {};
    traversable().drop_queued_script_traversals();
    traversable().stop_loading();
}

void ViewImplementation::did_stop_loading(Badge<CanonicalTraversable>, bool stopped_navigation)
{
    set_loading_state(false);
    if (!stopped_navigation) {
        m_last_stopped_navigation.clear();
        return;
    }
    did_end_uncommitted_navigation("stop-loading"sv);
}

// The address shown is the active entry's again, and a navigation WebDriver waits on is over.
void ViewImplementation::did_end_uncommitted_navigation(StringView reason)
{
    update_displayed_url();
    if (m_webdriver_navigation_observation.has_value())
        complete_webdriver_navigation();
    dump_session_history(reason);
}

void ViewImplementation::traverse_the_history_by_delta(int delta, Function<void()> on_ready)
{
    m_first_history_input_id = m_next_input_event_id;
    traverse_the_history_by_delta_impl(delta, move(on_ready));
}

void ViewImplementation::traverse_the_history_by_delta_impl(int delta, Function<void()> on_ready)
{
    if (on_before_browser_initiated_navigation)
        on_before_browser_initiated_navigation();

    if (!prepare_for_navigation()) {
        if (on_ready)
            on_ready();
        return;
    }
    traversable().traverse_the_history_by_delta(delta, move(on_ready));
}

void ViewImplementation::traverse_the_history_to_step(i32 step, Function<void()> on_ready)
{
    m_first_history_input_id = m_next_input_event_id;
    if (on_before_browser_initiated_navigation)
        on_before_browser_initiated_navigation();

    if (!prepare_for_navigation()) {
        if (on_ready)
            on_ready();
        return;
    }
    traversable().traverse_the_history_to_step(step, move(on_ready));
}

void ViewImplementation::will_apply_history_traversal_step(Web::HTML::CrossProcessId operation_id)
{
    leave_paused_page();
    if (m_webdriver_navigation_observation.has_value()
        && m_webdriver_navigation_observation->completion_source == WebDriverNavigationCompletionSource::CrashRecovery) {
        m_webdriver_navigation_observation->history_operation_id = operation_id;
    } else {
        begin_webdriver_navigation(WebDriverNavigationCompletionSource::HistoryTraversal, operation_id);
    }
    // A second press counts from this target, even if the traversal finishes before the page answers the press.
    m_history_input_step_index = traversable().effective_current_session_history_step_index();
    update_navigation_action_state();
    dump_session_history("traverse-apply-history-step"sv);
}

void ViewImplementation::did_apply_top_level_history_traversal_step(Web::HTML::CrossProcessId operation_id)
{
    complete_webdriver_history_traversal(operation_id);
}

// A traversal's load that activated no document leaves the tab loading only if something else is.
void ViewImplementation::did_not_activate_history_traversal_load()
{
    if (traversable().tracked_load_navigation_id().has_value())
        return;
    set_loading_state(false);
    notify_load_finish();
}

// A reload of the tab's document that did not apply leaves the tab loading only if something else is.
void ViewImplementation::did_not_apply_reload()
{
    if (traversable().tracked_load_navigation_id().has_value())
        return;
    set_loading_state(false);
    if (m_webdriver_navigation_observation.has_value())
        complete_webdriver_navigation();
}

void ViewImplementation::did_commit_history_step()
{
    m_is_leaving_paused_page = false;

    // A pending certificate warning belongs to the about:certificate page that shows it.
    if (m_certificate_warning.has_value() && !url().equals(URL::about_certificate(), URL::ExcludeFragment::Yes))
        m_certificate_warning.clear();

    did_update_url();
    update_navigation_action_state();
}

void ViewImplementation::did_resume_history_traversal(size_t previous_step_index)
{
    // A press made before the page went on with the traversal counts from the step it reached.
    if (m_history_input_step_index == previous_step_index)
        m_history_input_step_index = traversable().effective_current_session_history_step_index();
}

void ViewImplementation::did_finish_history_traversal(Web::HTML::CrossProcessId operation_id)
{
    m_is_leaving_paused_page = false;
    m_history_input_step_index = traversable().effective_current_session_history_step_index();
    complete_webdriver_history_traversal(operation_id);
    update_navigation_action_state();
    if (on_browser_history_traversal_complete)
        on_browser_history_traversal_complete();
    dump_session_history("webcontent-history-traversal-complete"sv);
}

Vector<ViewImplementation::SessionHistoryTraversalItem> ViewImplementation::session_history_traversal_items(int direction) const
{
    VERIFY(direction == -1 || direction == 1);

    auto const& session_history = traversable().session_history();
    auto used_steps = session_history.used_steps();
    auto current_used_step_index = session_history.current_used_step_index();

    Vector<SessionHistoryTraversalItem> items;
    auto append_item = [&](size_t target_step_index) {
        auto target_step = used_steps[target_step_index];
        items.append({ target_step, session_history.top_level_entry_for_step(target_step)->url });
    };

    if (direction < 0) {
        for (size_t target_step_index = current_used_step_index; target_step_index > 0; --target_step_index)
            append_item(target_step_index - 1);
    } else {
        for (size_t target_step_index = current_used_step_index + 1; target_step_index < used_steps.size(); ++target_step_index)
            append_item(target_step_index);
    }

    return items;
}

void ViewImplementation::zoom_in()
{
    if (m_zoom_level >= ZOOM_MAX_LEVEL)
        return;
    set_zoom_and_update_settings(round_to<int>((m_zoom_level + ZOOM_STEP) * 100) / 100.0);
}

void ViewImplementation::zoom_out()
{
    if (m_zoom_level <= ZOOM_MIN_LEVEL)
        return;
    set_zoom_and_update_settings(round_to<int>((m_zoom_level - ZOOM_STEP) * 100) / 100.0);
}

void ViewImplementation::set_zoom(double zoom_level)
{
    m_zoom_level = clamp_zoom_level(zoom_level);
    update_zoom();
}

void ViewImplementation::set_zoom_and_update_settings(double zoom_level)
{
    set_zoom(zoom_level);
    if (!m_zoom_is_per_tab)
        Application::settings().set_zoom_for_host(current_host_for_settings(), m_zoom_level, m_is_private);
}

void ViewImplementation::set_zoom_is_per_tab(bool per_tab)
{
    if (m_zoom_is_per_tab == per_tab)
        return;
    m_zoom_is_per_tab = per_tab;
    if (!per_tab)
        apply_zoom_for_current_host();
    ExtensionTabs::view_did_change(*this);
}

void ViewImplementation::reset_zoom()
{
    set_zoom_and_update_settings(1.0);
    page().async_reset_zoom();
}

void ViewImplementation::set_display_metadata(Optional<u64> display_id, double maximum_frames_per_second, Optional<float> high_dynamic_range_headroom)
{
    m_display_id = display_id;
    m_maximum_frames_per_second = maximum_frames_per_second;
    m_high_dynamic_range_headroom = high_dynamic_range_headroom;
    traversable().for_each_hosting_page([&](WebContentPage& page) {
        page.async_set_maximum_frames_per_second(m_maximum_frames_per_second);
        page.async_set_screen_shows_high_dynamic_range(m_high_dynamic_range_headroom.has_value());
        update_compositor_display_metadata(page);
    });
}

void ViewImplementation::set_frame_rate_capped(bool capped)
{
    if (m_frame_rate_capped == capped)
        return;
    m_frame_rate_capped = capped;
    traversable().for_each_hosting_page([&](WebContentPage& page) {
        page.async_set_frame_rate_capped(m_frame_rate_capped);
    });
}

void ViewImplementation::update_compositor_display_metadata(WebContentPage& page)
{
    Application::the().update_compositor_display_metadata(page.compositor_context_id(), m_display_id, m_maximum_frames_per_second, m_high_dynamic_range_headroom);
}

static void send_screen_rects_to_page(WebContentPage& page, ViewImplementation::ScreenRects const& screens)
{
    page.async_update_screen_rects(screens.rects, screens.available_rects, screens.main_screen_index);
}

void ViewImplementation::update_screen_rects()
{
    auto screens = screen_rects();
    if (!screens.has_value())
        return;
    traversable().for_each_hosting_page([&](WebContentPage& page) {
        send_screen_rects_to_page(page, *screens);
    });
}

void ViewImplementation::update_system_theme(Core::AnonymousBuffer const& theme)
{
    traversable().for_each_hosting_page([&](WebContentPage& page) {
        page.async_update_system_theme(theme);
        if (auto* settings_ui = as_if<SettingsUI>(page.web_ui().ptr()))
            settings_ui->update_website_appearance();
    });
}

void ViewImplementation::send_system_theme_to_page(WebContentPage& page)
{
    if (auto theme = system_theme(); theme.is_valid())
        page.async_update_system_theme(theme);
}

// NB: The event is handled once it leaves the queue of pending input events, or when it never enters it.
struct WebDriverInputData final : public Web::BrowserInputData {
    explicit WebDriverInputData(Function<void()> on_handled)
        : on_handled(move(on_handled))
    {
    }

    virtual ~WebDriverInputData() override { on_handled(); }

    Function<void()> on_handled;
};

void ViewImplementation::enqueue_webdriver_mouse_event(Badge<WebContentPage>, Web::MouseEvent event, Function<void()> on_handled)
{
    event.browser_data = make<WebDriverInputData>(move(on_handled));
    enqueue_input_event(move(event));
}

void ViewImplementation::enqueue_pinch_event_for_testing(Badge<WebContentPage>, Web::PinchEvent event)
{
    enqueue_input_event(event);
}

// https://html.spec.whatwg.org/multipage/interaction.html#activation-triggering-input-event
static bool is_activation_triggering_input_event(Web::InputEvent const& event)
{
    // An activation triggering input event is any event whose isTrusted attribute is true and whose type is one of:
    // - "keydown", provided the key is neither the Esc key nor a shortcut key reserved by the user agent;
    // - "mousedown";
    // NB: The pointer and touch events of the rest of the list follow the mouse events the view delivers.
    if (auto const* key_event = event.get_pointer<Web::KeyEvent>())
        return key_event->type == Web::KeyEvent::Type::KeyDown && key_event->key != Web::UIEvents::KeyCode::Key_Escape;
    if (auto const* mouse_event = event.get_pointer<Web::MouseEvent>())
        return mouse_event->type == Web::MouseEvent::Type::MouseDown;
    return false;
}

// NB: The shortcuts match the ones EventHandler pastes on.
static bool is_paste_shortcut(Web::InputEvent const& event)
{
    auto const* key_event = event.get_pointer<Web::KeyEvent>();
    if (!key_event || key_event->type != Web::KeyEvent::Type::KeyDown)
        return false;

    auto held = key_event->modifiers & (Web::UIEvents::Mod_Alt | Web::UIEvents::Mod_Ctrl | Web::UIEvents::Mod_Shift | Web::UIEvents::Mod_Super);
    if (key_event->key == Web::UIEvents::KeyCode::Key_Insert && held == Web::UIEvents::Mod_Shift)
        return true;
    if (key_event->key == Web::UIEvents::KeyCode::Key_Paste && held == 0)
        return true;

    if (key_event->key != Web::UIEvents::KeyCode::Key_V || (key_event->modifiers & Web::UIEvents::Mod_PlatformCtrl) == 0)
        return false;

#if defined(AK_OS_MACOS)
    return (key_event->modifiers & Web::UIEvents::Mod_Alt) == 0 || (key_event->modifiers & Web::UIEvents::Mod_Shift) != 0;
#else
    return (key_event->modifiers & Web::UIEvents::Mod_Alt) == 0;
#endif
}

// NB: A locked pointer is the mouse's. A pen or a touch still goes where it touches.
static bool is_mouse_input(Web::MouseEvent const& event)
{
    auto const* pointer = event.pointer_data.ptr();
    return !pointer || pointer->pointer_type == Web::PointerType::Mouse;
}

// A page busy for a while handles input late, and its activation counts from then. A page that never finishes handling
// the input keeps the activation no longer than this.
static constexpr auto longest_user_activation_delivery = AK::Duration::from_seconds(30);

static i8 history_traversal_delta(Web::InputEvent const& event)
{
    if (auto const* key = event.get_pointer<Web::KeyEvent>(); key && key->type == Web::KeyEvent::Type::KeyDown) {
        auto modifier = ViewImplementation::history_traversal_key_modifier();
        if (key->modifiers != modifier && key->modifiers != (modifier | Web::UIEvents::Mod_Keypad))
            return 0;
        if (key->key == Web::UIEvents::Key_Left)
            return -1;
        if (key->key == Web::UIEvents::Key_Right)
            return 1;
    }
    if (auto const* mouse = event.get_pointer<Web::MouseEvent>(); mouse && mouse->type == Web::MouseEvent::Type::MouseUp) {
        if (mouse->button == Web::UIEvents::MouseButton::Backward)
            return -1;
        if (mouse->button == Web::UIEvents::MouseButton::Forward)
            return 1;
    }
    return 0;
}

static CanonicalDocument* extension_command_document(ViewImplementation& source)
{
    if (source.is_extension_popup() || source.extension_sidebar_window().has_value()) {
        auto window = ExtensionTabs::window_id_of(source);
        if (!window.has_value())
            return nullptr;
        auto tab = ExtensionTabs::active_tab_of(*window);
        if (!tab.has_value() || !tab->has_traversable())
            return nullptr;
        return &tab->traversable().active_document();
    }
    return source.has_traversable() ? &source.traversable().active_document() : nullptr;
}

void ViewImplementation::enqueue_input_event(Web::InputEvent event)
{
    if (!m_accepts_input)
        return;

    // NB: A pinch event's scale delta must be finite to be sent over IPC. Drop a pinch event the platform gave us
    //     with a scale delta that is not finite.
    if (auto const* pinch_event = event.get_pointer<Web::PinchEvent>(); pinch_event && !isfinite(pinch_event->scale_delta))
        return;

    auto* key_event = event.get_pointer<Web::KeyEvent>();
    auto* mouse_event = event.get_pointer<Web::MouseEvent>();

    // https://w3c.github.io/pointerlock/#dfn-default-unlock-gesture
    // The ESC key is the recommended default unlock gesture for user agents with keyboard input. It is recommended that
    // the unlock gesture also match any used to exit fullscreen [FULLSCREEN].
    // NB: The view takes the gesture whichever page has the focus, so a page cannot keep the pointer. Exiting fullscreen
    //     does nothing to a page that is not fullscreen. The gesture works while the debugger is paused too, whose
    //     overlay a locked pointer cannot reach.
    if (key_event && key_event->type == Web::KeyEvent::Type::KeyDown && key_event->key == Web::UIEvents::KeyCode::Key_Escape && m_pointer_lock_holder.has_value()) {
        exit_pointer_lock();
        exit_fullscreen();
        m_swallows_escape_key_up = true;
        return;
    }
    // NB: The page that never heard of the press of the unlock gesture does not hear of its release either. A press that
    //     repeats once the lock ended reaches the page, and so does its release.
    if (key_event && key_event->key == Web::UIEvents::KeyCode::Key_Escape) {
        if (key_event->type == Web::KeyEvent::Type::KeyUp && exchange(m_swallows_escape_key_up, false))
            return;
        if (key_event->type == Web::KeyEvent::Type::KeyDown)
            m_swallows_escape_key_up = false;
    }

    if (m_debugger_paused) {
        if (mouse_event) {
            auto activated_action = handle_ui_overlay_mouse_event(m_debugger_overlay_pointer_state, *mouse_event, [](Gfx::IntSize viewport_size, double device_pixel_ratio) {
                return Compositing::paused_debugger_overlay_geometry(viewport_size, device_pixel_ratio).buttons();
            });
            if (activated_action.has_value()) {
                resume_debugger(*activated_action == Compositing::PausedDebuggerOverlayAction::StepOver
                        ? DebuggerResumeMode::StepOver
                        : DebuggerResumeMode::Continue);
            }
        }
        return;
    }

    if (m_has_picture_in_picture_controls && mouse_event && !mouse_event->pointer_data.ptr() && handle_picture_in_picture_controls_mouse_event(*mouse_event))
        return;

    if (key_event && key_event->type == Web::KeyEvent::Type::KeyDown)
        allow_text_replacement_request_for(key_event->key == Web::UIEvents::KeyCode::Key_Return ? '\n' : key_event->code_point);

    // User input enables a single request for an external URL.
    if ((key_event && key_event->type == Web::KeyEvent::Type::KeyDown && !key_event->repeat
            && first_is_one_of(key_event->key, Web::UIEvents::KeyCode::Key_Return, Web::UIEvents::KeyCode::Key_Space))
        || (mouse_event && mouse_event->type == Web::MouseEvent::Type::MouseDown
            && first_is_one_of(mouse_event->button, Web::UIEvents::MouseButton::Primary, Web::UIEvents::MouseButton::Middle))) {
        m_external_url_request_policy.allow_next_request();
    }

    // The page the input goes to gains activation, and so does the page displaying the tab, which hosts the top-level
    // traversable that is an ancestor of every navigable of the tab. A mouse event the page displaying the tab hands
    // to a child frame goes to the page hosting that frame once it does. The input gives activation while the page
    // handles it, and the pages keep it for the transient activation duration once the page finishes.
    auto gives_user_activation = is_activation_triggering_input_event(event);

    if (mouse_event && mouse_event->type == Web::MouseEvent::Type::MouseWheel) {
        mouse_event->wheel_delta_x /= zoom_level();
        mouse_event->wheel_delta_y /= zoom_level();
        mouse_event->wheel_tick_120ths_x /= zoom_level();
        mouse_event->wheel_tick_120ths_y /= zoom_level();
    }

    // Send the next event over to the WebContent to be handled by JS. We'll later get a message to say whether JS
    // prevented the default event behavior, at which point we either discard or handle that event, and then try to
    // process the next one.
    Web::set_input_event_id(event, m_next_input_event_id++);
    m_pending_input_events.append({ .event = move(event), .endpoint = page(), .tab_page = page(), .document_id = has_traversable() ? traversable().active_document().id() : Optional<Web::HTML::CrossProcessId> {} });

    auto& pending = m_pending_input_events.last();
    if (gives_user_activation) {
        auto now = MonotonicTime::now();
        pending.user_activation_time = now;
        m_inputs_to_open_links_in_new_tabs.remove_all_matching([&](auto const& input) {
            return now - input.delivered_at >= longest_user_activation_delivery;
        });
        m_inputs_to_open_links_in_new_tabs.append({ Web::input_event_id(pending.event), now });
    }
    if (is_paste_shortcut(pending.event))
        pending.paste_shortcut_time = MonotonicTime::now();
    // A focused navigable another page hosts takes key events directly.
    auto* key = pending.event.get_pointer<Web::KeyEvent>();
    if (key)
        pending.endpoint = focused_navigable_host();

    pending.history_delta = history_traversal_delta(pending.event);
    if (pending.history_delta) {
        auto document_id = traversable().active_document().id();
        auto step_index = traversable().effective_current_session_history_step_index();
        if (document_id != m_history_input_document_id || step_index != m_history_input_step_index) {
            m_first_history_input_id = Web::input_event_id(pending.event);
            m_history_input_document_id = document_id;
            m_history_input_step_index = step_index;
        }
    } else if (key && key->type == Web::KeyEvent::Type::KeyDown && Application::has_extension_registry() && !Application::extension_registry().extensions().is_empty()) {
        pending.shortcut_document = extension_command_document(*this);

        // Qt can supply text for an Alt shortcut. Let the page cancel the keydown, but don't
        // insert the character into an editor before the command gets a chance to run.
        // Leave Ctrl+Alt (AltGr) and non-ASCII text from alternate layouts alone.
        using namespace Web::UIEvents;
        if (key->should_insert_text && (key->modifiers & (Mod_Alt | Mod_Ctrl | Mod_Super)) == Mod_Alt
            && is_ascii(key->code_point)
            && ExtensionActions::dispatch_command(*this, ExtensionActions::command_shortcut(*key), ExtensionActions::CommandDispatch::CheckOnly))
            key->should_insert_text = false;
    }
    send_queued_input_events();
}

// Input waits for the compositor to finish scrolling for a key, so later input cannot overtake it.
void ViewImplementation::send_queued_input_events()
{
    // A page whose process is gone still displays the tab until another page takes its place.
    drop_input_events_if([](auto const& pending) { return !pending.endpoint->is_open(); }, FinishDroppedInput::Yes);

    bool awaiting_scroll_change = false;
    bool has_earlier_pinch_yet_to_zoom = false;
    for (size_t index = 0; index < m_pending_input_events.size(); ++index) {
        auto const& event = m_pending_input_events[index].event;
        // A middle press may start a scroll, and its release or Escape may end it. Wait for the page to say which
        // happened before deciding whether a later press ends the scroll.
        if (auto const* key = event.get_pointer<Web::KeyEvent>(); key && key->type == Web::KeyEvent::Type::KeyDown && key->key == Web::UIEvents::KeyCode::Key_Escape && m_middle_button_scroll.has_value())
            awaiting_scroll_change = true;
        if (auto const* mouse = event.get_pointer<Web::MouseEvent>(); mouse && is_mouse_input(*mouse)) {
            if (awaiting_scroll_change && mouse->type == Web::MouseEvent::Type::MouseDown)
                return;
            if (mouse->button == Web::UIEvents::MouseButton::Middle && first_is_one_of(mouse->type, Web::MouseEvent::Type::MouseDown, Web::MouseEvent::Type::MouseUp))
                awaiting_scroll_change = true;
        }
        // Pinches in different processes share the tab's visual viewport. A later pinch must not zoom it before an
        // earlier frame has dispatched its wheel event and, if uncanceled, returned for the zoom. A pinch the
        // compositor zoomed for holds back nothing, so a busy page does not hold back the zoom.
        if (m_pending_input_events[index].event.has<Web::PinchEvent>() && has_earlier_pinch_yet_to_zoom)
            continue;
        if (!m_pending_input_events[index].sent)
            send_input_event(index);
        if (auto const* pinch_event = m_pending_input_events[index].event.get_pointer<Web::PinchEvent>())
            has_earlier_pinch_yet_to_zoom = !pinch_event->async_zoom_performed_default_action;
        // The press goes straight to the page. Its release through the compositor could otherwise arrive first.
        if (auto const* mouse = event.get_pointer<Web::MouseEvent>(); mouse && mouse->ends_middle_button_scroll)
            return;
        if (m_pending_input_events[index].awaits_compositor_dispatch())
            return;
    }
}

// A key press may scroll in the compositor unless earlier input the pages have yet to handle is likely to change its
// target: a key press the compositor left to the page or a mouse event other than a move. Key release always reaches
// the compositor's keyboard scrolling, even if it could no longer accept a new scroll.
// NB: A handler of a key release or a pointer move may change the target too. We accept that, as waiting for those
//     would stall scrolling beside a busy page for every move of the pointer.
bool ViewImplementation::may_scroll_for_key_event_in_compositor(size_t index) const
{
    auto const& key_event = m_pending_input_events[index].event.get<Web::KeyEvent>();
    if (key_event.native_editing_binding_resolved || !Web::is_keyboard_scroll_key(key_event.key, Web::UIEvents::Mod_None))
        return false;
    if (key_event.type == Web::KeyEvent::Type::KeyUp)
        return true;
    for (size_t preceding = 0; preceding < index; ++preceding) {
        auto const& event = m_pending_input_events[preceding].event;
        if (auto const* key = event.get_pointer<Web::KeyEvent>()) {
            if (key->type == Web::KeyEvent::Type::KeyDown && !key->async_scroll_performed_default_action)
                return false;
        } else if (auto const* mouse = event.get_pointer<Web::MouseEvent>()) {
            if (mouse->buttons != 0 || !first_is_one_of(mouse->type, Web::MouseEvent::Type::MouseMove, Web::MouseEvent::Type::MouseLeave))
                return false;
        } else {
            return false;
        }
    }
    return true;
}

void ViewImplementation::send_input_event(size_t index)
{
    auto& pending = m_pending_input_events[index];
    pending.sent = true;
    pending.event.visit(
        [&](Web::KeyEvent& event) {
            event.document_id = pending.endpoint == pending.tab_page ? pending.document_id : OptionalNone {};
            pending.keyboard_dispatch_id = pending.endpoint->client().allocate_keyboard_dispatch_id({});
            pending.routed_through_compositor = pending.endpoint == page() && page().handle_and_dispatch_key_event_in_compositor(pending.keyboard_dispatch_id, event, may_scroll_for_key_event_in_compositor(index));
            pending.endpoint->async_key_event(event.clone_without_browser_data(), pending.keyboard_dispatch_id, pending.routed_through_compositor);
        },
        [&](Web::MouseEvent& event) {
            // The compositor scrolls or drags a scrollbar for the event when it can, then forwards the event to
            // WebContent behind the scroll updates that produced, consumes it, or hands it back for direct dispatch.
            // NB: A locked pointer neither scrolls nor drags a scrollbar, and its events go to the pointer-lock target
            //     wherever the pointer is. So while a page holds the lock, the mouse's events go straight to that page.
            //     The lock is the one held as the event leaves, as an event may wait behind a key event for the
            //     compositor while a lock begins or ends. The event of a lock that ended goes to the page, which drops
            //     it unless it is the release of a button.
            bool pointer_locked = is_mouse_input(event) && m_pointer_lock_holder.has_value() && !m_pointer_lock_holder->pending_reply.has_value();
            if (pointer_locked)
                pending.endpoint = m_pointer_lock_holder->page;

            if (event.type == Web::MouseEvent::Type::MouseDown && is_mouse_input(event) && m_middle_button_scroll.has_value()) {
                auto scroll = m_middle_button_scroll.release_value();
                auto navigable = traversable().find(scroll.navigable_id);
                if (navigable.has_value() && scroll.document.ptr() == &navigable->active_document()) {
                    if (auto host = scroll.document->host(); host && host->is_open()) {
                        event.ends_middle_button_scroll = true;
                        pending.user_activation_time.clear();
                        m_inputs_to_open_links_in_new_tabs.remove_all_matching([&](auto const& input) { return input.event_id == event.id; });
                        if (host != pending.endpoint)
                            host->async_end_middle_button_scroll_for_press(scroll.input_event_id);
                    }
                }
            }

            pending.keyboard_dispatch_id = pending.endpoint->client().last_keyboard_dispatch_id();
            if (!pointer_locked && !event.locked_pointer_movement.has_value() && !event.ends_middle_button_scroll && !event.pointer_data.ptr()
                && pending.endpoint->handle_and_dispatch_mouse_event_in_compositor(event)) {
                pending.routed_through_compositor = true;
                return;
            }

            Optional<Web::HTML::CrossProcessId> root_navigable_id;
            if (pointer_locked)
                root_navigable_id = m_pointer_lock_holder->root_navigable_id;
            pending.endpoint->async_mouse_event(root_navigable_id, event.clone_without_browser_data(), pending.keyboard_dispatch_id);
        },
        [&](Web::DragEvent& event) {
            auto cloned_event = event.clone_without_browser_data();
            cloned_event.files = move(event.files);

            pending.endpoint->async_drag_event(cloned_event, pending.endpoint->client().last_keyboard_dispatch_id());
        },
        [&](Web::PinchEvent const& event) {
            // The compositor zooms for the event when it can, then forwards the event to WebContent behind the scroll
            // updates that produced, or hands it back for direct dispatch.
            pending.keyboard_dispatch_id = pending.endpoint->client().last_keyboard_dispatch_id();
            if (pending.endpoint->handle_and_dispatch_pinch_event_in_compositor(event))
                pending.routed_through_compositor = true;
            else
                pending.endpoint->async_pinch_event({}, event, pending.keyboard_dispatch_id);
        });
}

void ViewImplementation::handle_external_url(Badge<WebContentPage>, URL::URL url, URL::Origin initiator_origin, bool has_transient_activation)
{
    handle_external_url(move(url), move(initiator_origin), has_transient_activation);
}

void ViewImplementation::handle_external_url_from_user_input(URL::URL const& url)
{
    // Browser UI actions can submit several URLs at once, for example when opening a bookmark folder. Keep those
    // requests ordered while a handler lookup or confirmation is in progress.
    m_pending_external_url_requests.enqueue({ url, this->url().origin() });
    process_next_external_url_request();
}

void ViewImplementation::process_next_external_url_request()
{
    while (!m_external_url_confirmation_pending && !m_pending_external_url_requests.is_empty()) {
        auto request = m_pending_external_url_requests.dequeue();
        m_external_url_request_policy.allow_request_from_browser_ui(request.url);
        handle_external_url(move(request.url), move(request.initiator_origin), false);
    }
}

void ViewImplementation::complete_external_url_request()
{
    VERIFY(m_external_url_confirmation_pending);
    m_external_url_confirmation_pending = false;

    if (m_pending_external_url_requests.is_empty())
        return;

    auto view_id = m_view_id;
    Core::deferred_invoke([view_id] {
        if (auto view = ViewImplementation::find_view_by_id(view_id); view.has_value())
            view->process_next_external_url_request();
    });
}

void ViewImplementation::handle_external_url(URL::URL url, URL::Origin initiator_origin, bool has_transient_activation)
{
    if (m_external_url_confirmation_pending)
        return;

    auto action = m_external_url_request_policy.decide(url, has_transient_activation);
    if (action == ExternalURLAction::Block)
        return;

    auto const headless_mode = Application::browser_options().headless_mode.has_value();
    if (!headless_mode && action == ExternalURLAction::Prompt && !on_request_external_url_confirmation)
        return;

    // Reserve the allowance while the handler is resolved. Browser UI allowances are specific to one navigation and
    // are never restored.
    auto request_source = m_external_url_request_policy.take_request_allowance();
    if (!request_source.has_value())
        return;

    if (headless_mode) {
        Application::the().display_error_dialog(MUST(String::formatted("External URL handling is unavailable in headless mode: {}", url)));
        return;
    }

    m_external_url_confirmation_pending = true;
    auto view_id = m_view_id;
    WeakPtr<CanonicalDocument> document;
    if (*request_source == ExternalURLRequestSource::Page) {
        auto& active_document = traversable().active_document();
        if (initiator_origin.is_same_origin(active_document.origin()))
            document = active_document.make_weak_ptr();
    }
    auto url_for_callback = url;
    Application::the().resolve_external_url_handler(url, [view_id, document, url = move(url_for_callback), initiator_origin = move(initiator_origin), action, request_source = *request_source](RefPtr<ExternalURLHandler> handler) mutable {
        auto view = ViewImplementation::find_view_by_id(view_id);
        if (!view.has_value())
            return;

        if (!handler) {
            // This is step 4 of this algorithm:
            // https://html.spec.whatwg.org/multipage/browsing-the-web.html#attempt-to-create-a-non-fetch-scheme-document
            // Handler resolution is asynchronous, so population has already finished without a document.
            //
            // 4. Handle url by displaying some sort of inline content, e.g., an error message because the specified
            //    scheme is not one of the supported protocols, or an inline prompt to allow the user to select a
            //    registered handler for the given scheme. Return the result of displaying the inline content given
            //    navigable, navigationParams's id, navigationParams's navigation timing type, and navigationParams's
            //    user involvement.
            // AD-HOC: It's too late for inline content. Warn same-origin pages. Only the browser UI gets a dialog.
            if (request_source == ExternalURLRequestSource::BrowserUI) {
                Application::the().display_error_dialog(MUST(String::formatted("No application is registered to open {}", url)));
            } else if (document && document->host() && document->host()->is_open()) {
                auto warning = MUST(String::formatted("No application is registered to open {}: URLs", url.scheme()));
                document->host()->async_log_console_warning(document->id(), warning);
            }
            if (auto current_view = ViewImplementation::find_view_by_id(view_id); current_view.has_value())
                current_view->complete_external_url_request();
            return;
        }

        if (handler->is_ladybird()) {
            view->complete_external_url_request();
            if (request_source == ExternalURLRequestSource::Page)
                view->m_external_url_request_policy.allow_next_request();
            return;
        }

        if (action == ExternalURLAction::Launch) {
            handler->launch(url, [view_id](bool success) {
                if (!success && ViewImplementation::find_view_by_id(view_id).has_value())
                    Application::the().display_error_dialog("Unable to open external URL"sv);
            });
            if (auto current_view = ViewImplementation::find_view_by_id(view_id); current_view.has_value())
                current_view->complete_external_url_request();
            return;
        }

        if (!view->on_request_external_url_confirmation) {
            if (request_source == ExternalURLRequestSource::Page)
                view->m_external_url_request_policy.allow_next_request();
            view->complete_external_url_request();
            return;
        }

        auto on_complete = [view_id, url, handler](bool accepted) {
            auto view = ViewImplementation::find_view_by_id(view_id);
            if (!view.has_value())
                return;

            if (accepted) {
                handler->launch(url, [view_id](bool success) {
                    if (!success && ViewImplementation::find_view_by_id(view_id).has_value())
                        Application::the().display_error_dialog("Unable to open external URL"sv);
                });
            }
            if (auto current_view = ViewImplementation::find_view_by_id(view_id); current_view.has_value())
                current_view->complete_external_url_request();
        };
        view->on_request_external_url_confirmation(url, initiator_origin, *handler, move(on_complete));
    });
}

Web::UIEvents::KeyModifier ViewImplementation::history_traversal_key_modifier()
{
#if defined(AK_OS_MACOS)
    return Web::UIEvents::KeyModifier::Mod_Super;
#else
    return Web::UIEvents::KeyModifier::Mod_Alt;
#endif
}

static bool dispatch_extension_command(ViewImplementation& view, Web::KeyEvent const& event, CanonicalDocument const* document)
{
    using namespace Web::UIEvents;
    if (event.type != Web::KeyEvent::Type::KeyDown || !Application::has_extension_registry() || Application::extension_registry().extensions().is_empty())
        return false;
    auto shortcut = ExtensionActions::command_shortcut(event);
    if (shortcut.is_empty())
        return false;
    auto check_only = event.repeat || !document || document != extension_command_document(view);
    return ExtensionActions::dispatch_command(view, shortcut, check_only ? ExtensionActions::CommandDispatch::CheckOnly : ExtensionActions::CommandDispatch::Execute);
}

void ViewImplementation::did_finish_handling_input_event(Badge<WebContentPage>, WebContentPage const& reporting_page, u64 event_id, Web::EventResult event_result, Optional<Web::HTML::CrossProcessId> scrolling_navigable_id)
{
    // Adjacent events can be handled by different processes, which finish them in no particular order.
    auto index = m_pending_input_events.find_first_index_if([&](auto const& pending) { return Web::input_event_id(pending.event) == event_id; });
    if (!index.has_value() || m_pending_input_events[*index].endpoint.ptr() != &reporting_page)
        return;
    // Keep the returned default action in its original position. Removing it and scheduling the queue first would
    // let a later pinch overtake it, which changes the zoom when focal points differ or a scale limit is reached.
    auto& pending_input = m_pending_input_events[*index];
    auto pinch_default_action_returned = event_result == Web::EventResult::Accepted
        || (pending_input.forwarded_to_child_frame && event_result != Web::EventResult::Handled && event_result != Web::EventResult::Cancelled);
    // A gesture the page canceled stays canceled, even once the pinch moves to where nothing cancels it.
    if (auto const* pinch_event = pending_input.event.get_pointer<Web::PinchEvent>()) {
        if (!pinch_event->continues_gesture)
            m_pinch_gesture_was_canceled = false;
        if (event_result == Web::EventResult::Cancelled)
            m_pinch_gesture_was_canceled = true;
    }
    if (auto* pinch_event = pending_input.event.get_pointer<Web::PinchEvent>();
        pinch_event && pinch_default_action_returned && !m_pinch_gesture_was_canceled && !pinch_event->wheel_event_was_dispatched && !pinch_event->async_zoom_performed_default_action) {
        pinch_event->wheel_event_was_dispatched = true;
        pending_input.endpoint = page();
        pending_input.sent = false;
        // NB: WebContent's answer travels on another connection than the compositor's and may overtake it. What the
        //     compositor still answers for this trip must not be taken for an answer to the next one.
        pending_input.expects_stale_compositor_answer = pending_input.routed_through_compositor;
        pending_input.routed_through_compositor = false;
        send_queued_input_events();
        return;
    }

    // The focus can move to a navigable in another process while a key event is on its way to the page that had it,
    // which then drops the event. The page the focus moved to takes the event instead, as long as the tab shows the same
    // document.
    if (pending_input.event.has<Web::KeyEvent>() && event_result == Web::EventResult::Dropped && !pending_input.redirected_after_focus_moved && shows_document(pending_input.document_id)) {
        if (auto& host = focused_navigable_host(); &host != pending_input.endpoint.ptr()) {
            pending_input.redirected_after_focus_moved = true;
            pending_input.endpoint = host;
            pending_input.sent = false;
            pending_input.expects_stale_compositor_answer = pending_input.routed_through_compositor;
            pending_input.routed_through_compositor = false;
            send_queued_input_events();
            return;
        }
    }

    if (scrolling_navigable_id.has_value() && pending_input.sent && event_result == Web::EventResult::Handled) {
        auto const* mouse = pending_input.event.get_pointer<Web::MouseEvent>();
        if (mouse && is_mouse_input(*mouse) && mouse->type == Web::MouseEvent::Type::MouseDown && mouse->button == Web::UIEvents::MouseButton::Middle && !mouse->ends_middle_button_scroll) {
            auto navigable = reporting_page.hosted_navigable(*scrolling_navigable_id);
            if (navigable.has_value() && reporting_page.hosts_active_document_of(*navigable))
                m_middle_button_scroll = MiddleButtonScroll { event_id, *scrolling_navigable_id, navigable->active_document().make_weak_ptr() };
        }
    }

    auto pending = m_pending_input_events.take(*index);
    send_queued_input_events();

    // The renderer's activation counts from when it handled the event, so the activation the event gives does too. An
    // event the page dropped gives none, and opens no link.
    if (event_result == Web::EventResult::Dropped) {
        m_inputs_to_open_links_in_new_tabs.remove_all_matching([&](auto const& input) { return input.event_id == event_id; });
    } else if (pending.user_activation_time.has_value()) {
        // The page displaying the tab may show another document by now, which the user hasn't activated.
        auto shows_same_document = shows_document(pending.document_id);
        if (shows_same_document)
            page().give_user_activation();
        if (shows_same_document || pending.endpoint != page())
            pending.endpoint->give_user_activation();
    }

    finish_input_event(pending, event_result);
}

bool ViewImplementation::shows_document(Optional<Web::HTML::CrossProcessId> const& document_id) const
{
    return has_traversable() && traversable().active_document().id() == document_id;
}

Optional<Web::HTML::CrossProcessId> ViewImplementation::id_of_focused_document() const
{
    if (!has_traversable())
        return {};
    if (auto const& focused_navigable_id = traversable().focused_navigable_id(); focused_navigable_id.has_value()) {
        if (auto navigable = traversable().find(*focused_navigable_id); navigable.has_value())
            return navigable->active_document().id();
    }
    return traversable().active_document().id();
}

void ViewImplementation::finish_input_event(PendingInputEvent& pending, Web::EventResult event_result)
{
    if (auto* key_event = pending.event.get_pointer<Web::KeyEvent>())
        key_event->document_id = pending.document_id;

    auto traverse = [&] {
        // A frame can cancel a press and be removed before it answers, so its press is dropped.
        auto lost_answer = !pending.endpoint->is_open() && pending.endpoint != pending.tab_page;
        if (!lost_answer && page().is_open() && m_history_input_document_id == traversable().active_document().id()
            && Web::input_event_id(pending.event) >= m_first_history_input_id
            && m_history_input_step_index == traversable().effective_current_session_history_step_index()) {
            if (on_history_traversal_from_input)
                on_history_traversal_from_input(pending.event);
            traverse_the_history_by_delta_impl(pending.history_delta, nullptr);
        }
    };

    auto const& event = pending.event;
    // A view can decide what a mouse event goes on to do by whether the page handled it, such as whether the page
    // claimed the press that starts a drag.
    if (auto const* mouse_event = event.get_pointer<Web::MouseEvent>()) {
        if (mouse_event->pointer_data.ptr())
            return;
        if (on_finish_handling_mouse_event)
            on_finish_handling_mouse_event(*mouse_event, event_result);

        // A zooming wheel step zooms the browser, unless the page cancelled its wheel event.
        if (mouse_event->type == Web::MouseEvent::Type::MouseWheel && pending.endpoint->is_open() && event_result != Web::EventResult::Cancelled
            && Web::wheel_step_zooms_the_browser(mouse_event->modifiers, mouse_event->wheel_delta_precision)) {
            if (mouse_event->wheel_delta_y < 0)
                zoom_in();
            else if (mouse_event->wheel_delta_y > 0)
                zoom_out();
            return;
        }

        // NB: The buttons of a locked pointer are all the page's, so its back and forward buttons traverse nothing.
        if (pending.history_delta && event_result != Web::EventResult::Cancelled && !mouse_event->locked_pointer_movement.has_value())
            traverse();
        return;
    }

    if (event_result == Web::EventResult::Handled || event_result == Web::EventResult::Cancelled)
        return;

    if (pending.history_delta) {
        traverse();
        return;
    }

    // The clipboard may hold something else by the time a slow page leaves a paste shortcut to the browser.
    if (is_paste_shortcut(event) && MonotonicTime::now() - pending.delivered_at >= longest_user_activation_delivery)
        return;

    if (auto const* key = event.get_pointer<Web::KeyEvent>(); key && dispatch_extension_command(*this, *key, pending.shortcut_document.ptr()))
        return;

    // Here we handle events that were not consumed by the WebContent. Propagate the event back
    // to the concrete view implementation.
    event.visit(
        [this](Web::KeyEvent const& event) {
            if (on_finish_handling_key_event)
                on_finish_handling_key_event(event);
        },
        [this](Web::DragEvent const& event) {
            if (on_finish_handling_drag_event)
                on_finish_handling_drag_event(event);
        },
        [](auto const&) { });
}

void ViewImplementation::did_forward_input_event(Badge<WebContentPage>, WebContentPage const& reporting_page, u64 event_id, WebContentPage& endpoint)
{
    auto index = m_pending_input_events.find_first_index_if([&](auto const& pending) { return Web::input_event_id(pending.event) == event_id; });
    if (!index.has_value() || m_pending_input_events[*index].endpoint.ptr() != &reporting_page)
        return;
    m_pending_input_events[*index].endpoint = endpoint;
    m_pending_input_events[*index].forwarded_to_child_frame = true;
}

void ViewImplementation::did_forward_pinch_event(Badge<WebContentPage>, WebContentPage const& reporting_page, Web::PinchEvent const& event, WebContentPage& endpoint)
{
    auto index = m_pending_input_events.find_first_index_if([&](auto const& pending) { return Web::input_event_id(pending.event) == event.id; });
    if (!index.has_value() || m_pending_input_events[*index].endpoint.ptr() != &reporting_page)
        return;
    auto& pending = m_pending_input_events[*index];
    auto* pinch_event = pending.event.get_pointer<Web::PinchEvent>();
    if (!pinch_event)
        return;
    pending.endpoint = endpoint;
    pending.forwarded_to_child_frame = true;
    // The page may have coalesced earlier steps of the pinch into the event, which the zoom asked for later includes.
    pinch_event->scale_delta = event.scale_delta;
    pinch_event->async_zoom_performed_default_action = event.async_zoom_performed_default_action;
}

// The earliest input the page has yet to finish handling that gives it user activation: input the page handles, or
// input to the page displaying the tab, which hosts an ancestor of every navigable of the tab.
Optional<size_t> ViewImplementation::index_of_input_in_flight_giving_user_activation_to(WebContentPage const& page) const
{
    auto now = MonotonicTime::now();
    return m_pending_input_events.find_first_index_if([&](auto const& pending) {
        return pending.user_activation_time.has_value()
            && now - *pending.user_activation_time < longest_user_activation_delivery
            && (pending.endpoint.ptr() == &page || &this->page() == &page);
    });
}

bool ViewImplementation::is_delivering_user_activation_to(WebContentPage const& page) const
{
    return index_of_input_in_flight_giving_user_activation_to(page).has_value();
}

// NB: A page handles its input in the order the view delivered it, so the earliest input to the page that the page has
//     yet to finish is the input it is handling, if any. Each paste shortcut lets the page read the clipboard once.
bool ViewImplementation::take_paste_shortcut_handled_by(Badge<WebContentPage>, WebContentPage const& page)
{
    auto index = m_pending_input_events.find_first_index_if([&](auto const& pending) { return pending.endpoint.ptr() == &page; });
    if (!index.has_value())
        return false;
    auto paste_shortcut_time = exchange(m_pending_input_events[*index].paste_shortcut_time, {});
    return paste_shortcut_time.has_value() && MonotonicTime::now() - *paste_shortcut_time < longest_user_activation_delivery;
}

void ViewImplementation::consume_user_activation_of_input_in_flight_to(Badge<WebContentPage>, WebContentPage const& page)
{
    if (auto index = index_of_input_in_flight_giving_user_activation_to(page); index.has_value())
        m_pending_input_events[*index].user_activation_time.clear();
}

// NB: A page handles its input in the order the view delivered it, so the earliest input to the page that the page has
//     yet to finish is the input it is handling, if any.
void ViewImplementation::consume_user_activation_of_input_handled_by(Badge<WebContentPage>, WebContentPage const& page)
{
    auto index = m_pending_input_events.find_first_index_if([&](auto const& pending) { return pending.endpoint.ptr() == &page; });
    if (index.has_value())
        m_pending_input_events[*index].user_activation_time.clear();
}

bool ViewImplementation::take_input_to_open_link_in_new_tab(Badge<WebContentPage>, WebContentPage const& page)
{
    // NB: Automation lets a renderer synthesize the input that opens a link.
    if (WebContentClient::renderers_may_synthesize_input_for_testing() || is_running_webdriver_input_command_in(page))
        return true;
    // NB: Each press opens at most one link, the earliest press first, and only while a page could still be handling it.
    auto now = MonotonicTime::now();
    m_inputs_to_open_links_in_new_tabs.remove_all_matching([&](auto const& input) {
        return now - input.delivered_at >= longest_user_activation_delivery;
    });
    if (m_inputs_to_open_links_in_new_tabs.is_empty())
        return false;
    m_inputs_to_open_links_in_new_tabs.remove(0);
    return true;
}

void ViewImplementation::did_lose_input_event_endpoint(Badge<WebContentPage>, WebContentPage& page, WebContentProcessLost process_lost)
{
    drop_input_events_if([&](auto const& pending) { return pending.endpoint.ptr() == &page; },
        process_lost == WebContentProcessLost::Yes ? FinishDroppedInput::No : FinishDroppedInput::Yes);
    send_queued_input_events();
}

void ViewImplementation::drop_input_events_if(Function<bool(PendingInputEvent const&)> const& should_drop, FinishDroppedInput finish_dropped_input)
{
    Vector<PendingInputEvent> dropped;
    m_pending_input_events.remove_all_matching([&](PendingInputEvent& pending) {
        if (!should_drop(pending))
            return false;
        auto event_id = Web::input_event_id(pending.event);
        m_inputs_to_open_links_in_new_tabs.remove_all_matching([&](auto const& input) { return input.event_id == event_id; });
        if (finish_dropped_input == FinishDroppedInput::Yes && (pending.event.has<Web::KeyEvent>() || pending.event.has<Web::MouseEvent>()))
            dropped.append(move(pending));
        return true;
    });
    if (dropped.is_empty())
        return;

    // A shortcut can close the view, so let the page finish closing before running any of the callbacks.
    Core::deferred_invoke([weak_this = make_weak_ptr(), dropped = move(dropped)] mutable {
        for (auto& event : dropped) {
            if (!weak_this)
                return;
            weak_this->finish_input_event(event, Web::EventResult::Dropped);
        }
    });
}

void ViewImplementation::did_consume_input_event_in_compositor(Badge<WebContentPage>, u64 event_id)
{
    // The compositor performed the default action itself, so there is no result to hand to the view, and the page got
    // no input to open a link with.
    m_pending_input_events.remove_first_matching([&](auto const& pending) { return Web::input_event_id(pending.event) == event_id; });
    m_inputs_to_open_links_in_new_tabs.remove_all_matching([&](auto const& input) { return input.event_id == event_id; });
    send_queued_input_events();
}

void ViewImplementation::did_not_dispatch_input_event_through_compositor(Badge<WebContentPage>, u64 event_id)
{
    auto index = m_pending_input_events.find_first_index_if([&](auto const& pending) { return Web::input_event_id(pending.event) == event_id; });
    if (!index.has_value())
        return;

    auto& pending = m_pending_input_events[*index];
    if (!pending.routed_through_compositor)
        return;
    pending.routed_through_compositor = false;
    pending.event.visit(
        [&](Web::KeyEvent const&) {
            pending.endpoint->async_dispatch_key_event_without_scrolling(pending.keyboard_dispatch_id);
        },
        [&](Web::MouseEvent const& event) {
            pending.endpoint->async_mouse_event({}, event.clone_without_browser_data(), pending.keyboard_dispatch_id);
        },
        [&](Web::PinchEvent const& event) {
            pending.endpoint->async_pinch_event({}, event, pending.keyboard_dispatch_id);
        },
        [](auto const&) {
            VERIFY_NOT_REACHED();
        });
    send_queued_input_events();
}

void ViewImplementation::did_dispatch_input_event_through_compositor(Badge<WebContentPage>, u64 event_id, bool performed_default_action)
{
    auto index = m_pending_input_events.find_first_index_if([&](auto const& pending) { return Web::input_event_id(pending.event) == event_id; });
    if (!index.has_value())
        return;

    auto& pending = m_pending_input_events[*index];
    if (exchange(pending.expects_stale_compositor_answer, false))
        return;
    if (!pending.routed_through_compositor)
        return;
    if (auto* key_event = pending.event.get_pointer<Web::KeyEvent>())
        key_event->async_scroll_performed_default_action = performed_default_action;
    else if (auto* pinch_event = pending.event.get_pointer<Web::PinchEvent>())
        pinch_event->async_zoom_performed_default_action = performed_default_action;
    else
        return;
    // WebContent finishes the event from here on, as it does an event the view sends it directly.
    pending.routed_through_compositor = false;
    send_queued_input_events();
}

void ViewImplementation::discard_input_events_routed_through_lost_compositor(Badge<Application>)
{
    // The compositor may have forwarded some of these before it died, and WebContent does not de-duplicate event ids,
    // so sending them again could run an event twice. Acknowledgements that still arrive for them are ignored.
    // NB: A pinch is no longer marked as routed once the compositor forwarded it, but may have been lost on its way.
    m_pending_input_events.remove_all_matching([](PendingInputEvent const& pending) {
        return pending.routed_through_compositor || (pending.sent && pending.event.has<Web::PinchEvent>());
    });
    send_queued_input_events();
}

// A process that hosts a WebUI hosts only the browser's own pages, which follow the interface theme.
Web::CSS::PreferredColorScheme ViewImplementation::preferred_color_scheme_for_page(WebContentPage const& page) const
{
    if (page.client().hosted_web_ui().has_value())
        return Application::the().interface_color_scheme();
    return Application::the().website_color_scheme();
}

bool ViewImplementation::websites_prefer_dark()
{
    auto color_scheme = Application::the().website_color_scheme();
    if (color_scheme != Web::CSS::PreferredColorScheme::Auto)
        return color_scheme == Web::CSS::PreferredColorScheme::Dark;
    auto theme = system_theme();
    return theme.is_valid() && Gfx::PaletteImpl::create_with_anonymous_buffer(move(theme))->flag(Gfx::FlagRole::IsDark);
}

void ViewImplementation::preferred_color_scheme_changed()
{
    set_page_background_color(preferred_canvas_background_color());

    traversable().for_each_hosting_page([&](WebContentPage& page) {
        page.async_set_preferred_color_scheme(preferred_color_scheme_for_page(page));
        if (auto* settings_ui = as_if<SettingsUI>(page.web_ui().ptr()))
            settings_ui->update_website_appearance();
    });
}

void ViewImplementation::update_interface_color_scheme()
{
    traversable().for_each_hosting_page([&](WebContentPage& page) {
        if (page.client().hosted_web_ui().has_value())
            page.async_set_preferred_color_scheme(preferred_color_scheme_for_page(page));
    });
}

// Pages can't read the platform's settings, so Auto reaches them as what the platform asks for.
static Web::CSS::PreferredContrast contrast_for_pages()
{
    auto contrast = Application::the().preferred_contrast();
    if (contrast != Web::CSS::PreferredContrast::Auto)
        return contrast;
    return Application::the().platform_prefers_more_contrast() ? Web::CSS::PreferredContrast::More : Web::CSS::PreferredContrast::NoPreference;
}

void ViewImplementation::preferred_contrast_changed()
{
    traversable().for_each_hosting_page([&](WebContentPage& page) {
        page.async_set_preferred_contrast(contrast_for_pages());
    });
}

// Pages can't read the platform's settings, so Auto reaches them as what the platform asks for.
static Web::CSS::PreferredMotion motion_for_pages()
{
    auto motion = Application::the().preferred_motion();
    if (motion != Web::CSS::PreferredMotion::Auto)
        return motion;
    return Application::the().platform_prefers_reduced_motion() ? Web::CSS::PreferredMotion::Reduce : Web::CSS::PreferredMotion::NoPreference;
}

void ViewImplementation::preferred_motion_changed()
{
    traversable().for_each_hosting_page([&](WebContentPage& page) {
        page.async_set_preferred_motion(motion_for_pages());
    });
}

static void send_browsing_behavior(WebContentPage const& page)
{
    page.async_set_browsing_behavior(Application::settings().browsing_behavior());
}

static void send_autoplay_settings(WebContentPage const& page)
{
    auto const& web_content_options = Application::web_content_options();

    if (web_content_options.enable_autoplay == EnableAutoplay::Yes) {
        page.async_set_autoplay_settings(Web::HTML::AutoplayPolicy::AllowAudioAndVideo, {});
    } else {
        auto const& autoplay_settings = Application::settings().autoplay_settings();
        page.async_set_autoplay_settings(autoplay_settings.policy, autoplay_settings.site_filters);
    }
}

static void send_global_privacy_control(WebContentPage const& page)
{
    page.async_set_enable_global_privacy_control(Application::settings().global_privacy_control() == GlobalPrivacyControl::Yes);
}

static void send_network_prediction_enabled(WebContentPage const& page)
{
    page.async_set_network_prediction_enabled(Application::the().network_prediction_enabled());
}

static void send_offers_to_trust_certificates(WebContentPage const& page)
{
    auto const& settings = Application::settings();
    auto self_signed = settings.config_variable_as_bool(ConfigVariableID::OfferToTrustSelfSignedCertificates);
    auto invalid = self_signed && settings.config_variable_as_bool(ConfigVariableID::OfferToTrustInvalidCertificates);
    page.async_set_offers_to_trust_certificates(self_signed, invalid);
}

// Only a page hosting the tab's traversable takes this request: It applies to the page's local traversable, which a page
// embedding an out-of-process iframe doesn't have.
static void send_force_dark(WebContentPage const& page)
{
    auto const& settings = Application::settings();
    page.async_set_force_dark_settings(settings.content_settings().enable_force_dark, settings.force_dark_per_host(page.client().is_private()));
}

void ViewImplementation::send_tab_state(WebContentPage& page)
{
    page.async_set_window_position(m_window_position.value_or(Gfx::IntPoint {}).to_type<Web::DevicePixels>());
    page.async_set_window_size(m_window_size.value_or(Gfx::IntSize {}).to_type<Web::DevicePixels>());
    page.async_set_maximum_frames_per_second(m_maximum_frames_per_second);
    page.async_set_screen_shows_high_dynamic_range(m_high_dynamic_range_headroom.has_value());
    page.async_set_frame_rate_capped(m_frame_rate_capped);
    page.async_set_has_focus(traversable().has_system_focus());
    if (auto focused_navigable_id = traversable().focused_navigable_id(); focused_navigable_id.has_value())
        page.async_set_focused_navigable(*focused_navigable_id);
    page.async_set_viewport_is_fullscreen(is_fullscreen());
    // NB: Nothing ever renders a background page, in any process that hosts its documents.
    page.async_set_page_is_never_rendered(m_is_extension_background_page);
    if (Application::browser_options().webdriver_browser_endpoint.has_value())
        Application::the().push_webdriver_session_config(page);
    Application::the().apply_view_options({}, page);
    send_force_dark(page);
    send_force_dark_to_embedded_page(page);
    if (auto screens = screen_rects(); screens.has_value())
        send_screen_rects_to_page(page, *screens);
    send_system_theme_to_page(page);
    page.async_set_preferred_color_scheme(preferred_color_scheme_for_page(page));
    page.async_set_preferred_contrast(contrast_for_pages());
    page.async_set_preferred_motion(motion_for_pages());
    page.async_set_preferred_languages(Application::settings().languages());
    page.async_set_zoom_level(m_zoom_level);
    send_browsing_behavior(page);
    send_autoplay_settings(page);
    send_global_privacy_control(page);
    send_network_prediction_enabled(page);
    send_offers_to_trust_certificates(page);
    auto* spell_checker = Application::the().spell_checker();
    page.async_set_spell_checking_available(spell_checker != nullptr);
    page.async_set_writing_suggestions_available(spell_checker && spell_checker->can_suggest());
    m_page_translation->did_create_page(page);
    send_geolocation_emulated_position(page);
    page.async_set_has_picture_in_picture_support(Application::the().supports_picture_in_picture());
}

void ViewImplementation::invalidate_document_cookie_versions(HashTable<String> const& changed_domains)
{
    for (auto const& [host, index] : m_document_cookie_version_indices) {
        if (any_of(changed_domains, [&](auto const& domain) { return HTTP::Cookie::domain_matches(host, domain); }))
            Core::increment_shared_version(m_document_cookie_version_buffer, index);
    }
}

void ViewImplementation::notify_cookies_changed(ReadonlySpan<HTTP::Cookie::Cookie> page_cookies, ReadonlySpan<HTTP::Cookie::Cookie> host_cookies)
{
    if (!page_cookies.is_empty())
        page().async_cookies_changed(traversable().active_document().id(), page_cookies);
    if (m_on_host_cookie_change)
        m_on_host_cookie_change(Vector<HTTP::Cookie::Cookie> { host_cookies });
}

void ViewImplementation::listen_for_host_cookie_changes(DevTools::DevToolsDelegate::OnHostCookieChange on_cookie_change)
{
    m_on_host_cookie_change = move(on_cookie_change);
}

void ViewImplementation::stop_listening_for_host_cookie_changes()
{
    m_on_host_cookie_change = nullptr;
}

void ViewImplementation::notify_storage_changed(DevTools::DevToolsDelegate::StorageChange change)
{
    for (auto& listener : m_storage_change_listeners)
        listener.value(change);
}

u64 ViewImplementation::add_storage_change_listener(DevTools::DevToolsDelegate::OnStorageChange on_storage_change)
{
    auto listener_id = m_next_storage_change_listener_id++;
    m_storage_change_listeners.set(listener_id, move(on_storage_change));
    return listener_id;
}

void ViewImplementation::remove_storage_change_listener(u64 listener_id)
{
    m_storage_change_listeners.remove(listener_id);
}

void ViewImplementation::did_receive_network_activity(u64 request_id, Web::Fetch::Engine::Event::TransportActivity const& network_activity)
{
    network_activity.activity.visit(
        [&](Web::Fetch::Engine::Event::TransportActivity::RequestStarted const& started) {
            if (on_network_request_started) {
                auto referrer_policy = MUST(String::from_utf8(Web::ReferrerPolicy::to_string(started.referrer_policy)));
                on_network_request_started(request_id, started.url, started.method, started.headers, MUST(ByteBuffer::copy(started.body.bytes())), started.initiator_type, move(referrer_policy), started.is_navigation_request, started.priority);
            }
        },
        [&](Web::Fetch::Engine::Event::TransportActivity::ResponseHeaders const& headers) {
            if (on_network_response_headers_received)
                on_network_response_headers_received(request_id, headers.status_code, headers.reason_phrase, headers.headers, headers.cache_state);
        },
        [&](Web::Fetch::Engine::Event::TransportActivity::ResponseBodyBytes const& body_bytes) {
            if (on_network_response_body_received)
                on_network_response_body_received(request_id, MUST(ByteBuffer::copy(body_bytes.bytes.bytes())));
        },
        [&](Web::Fetch::Engine::Event::TransportActivity::RequestFinished const& finished) {
            if (on_network_request_finished)
                on_network_request_finished(request_id, finished.total_size, finished.timing_info, finished.network_error);
        });
}

void ViewImplementation::notify_indexed_database_changed(JsonObject update)
{
    for (auto& listener : m_indexed_database_change_listeners)
        listener.value(update);
}

u64 ViewImplementation::add_indexed_database_change_listener(DevTools::DevToolsDelegate::OnIndexedDatabaseChange on_indexed_database_change)
{
    auto listener_id = m_next_indexed_database_change_listener_id++;
    m_indexed_database_change_listeners.set(listener_id, move(on_indexed_database_change));
    return listener_id;
}

void ViewImplementation::remove_indexed_database_change_listener(u64 listener_id)
{
    m_indexed_database_change_listeners.remove(listener_id);
}

ErrorOr<Core::SharedVersionIndex> ViewImplementation::ensure_document_cookie_version_index(Badge<WebContentPage>, String const& domain)
{
    return m_document_cookie_version_indices.try_ensure(domain, [&]() -> ErrorOr<Core::SharedVersionIndex> {
        Core::SharedVersionIndex document_index = m_document_cookie_version_indices.size();

        if (!Core::initialize_shared_version(m_document_cookie_version_buffer, document_index)) {
            dbgln("Reached maximum document cookie version count for {}, cannot create new version for {}", url(), domain);
            return Error::from_string_literal("Reached maximum document cookie version count");
        }

        return document_index;
    });
}

Optional<Core::SharedVersion> ViewImplementation::document_cookie_version(URL::URL const& url) const
{
    auto domain = HTTP::Cookie::canonicalize_domain(url);
    if (!domain.has_value())
        return {};

    auto document_index = m_document_cookie_version_indices.get(*domain);
    if (!document_index.has_value())
        return {};

    return Core::get_shared_version(m_document_cookie_version_buffer, *document_index);
}

NonnullRefPtr<Core::Promise<ByteString>> ViewImplementation::selected_text()
{
    auto promise = Core::Promise<ByteString>::construct();
    focused_navigable_host().async_get_selected_text(m_page_requests.track(IPC::settling(promise)));
    return promise;
}

// The selected text with its white space collapsed, or none where nothing is left.
static Optional<String> selection_with_whitespace_collapsed(StringView selection)
{
    auto collapsed_selection = MUST(Web::Infra::strip_and_collapse_whitespace(selection));
    if (collapsed_selection.is_empty())
        return {};
    return collapsed_selection;
}

NonnullRefPtr<Core::Promise<Optional<DictionaryLookup>>> ViewImplementation::request_dictionary_lookup(Optional<Web::DevicePixelPoint> position)
{
    auto promise = Core::Promise<Optional<DictionaryLookup>>::construct();
    focused_navigable_host().async_get_dictionary_lookup(position, m_page_requests.track(IPC::settling(promise)));

    return promise->map<Optional<DictionaryLookup>>([this](auto& lookup) -> Optional<DictionaryLookup> {
        if (!lookup.has_value())
            return {};

        auto collapsed_selection = MUST(Web::Infra::strip_and_collapse_whitespace(lookup->text));
        if (collapsed_selection.is_empty())
            return {};

        auto result = lookup;
        // The baseline origin is in the viewport of the local root of the focused navigable.
        if (result->baseline_origin.has_value())
            result->baseline_origin->translate_by(traversable().focused_navigable_host_offset().to_type<int>());
        result->text = move(collapsed_selection);
        return result;
    });
}

bool ViewImplementation::look_up_selected_text_at(Gfx::IntPoint widget_position)
{
    if (!on_request_dictionary_lookup)
        return false;

    auto position = to_content_position(widget_position).to_type<Web::DevicePixels>() - traversable().focused_navigable_host_offset();
    request_dictionary_lookup(position)->when_resolved([weak_this = make_weak_ptr(), widget_position](auto& lookup) {
        if (!weak_this || !lookup.has_value())
            return;
        auto lookup_position = lookup->baseline_origin.has_value() ? weak_this->to_widget_position(*lookup->baseline_origin) : widget_position;
        weak_this->on_request_dictionary_lookup(*lookup, lookup_position);
    });
    return true;
}

void ViewImplementation::select_all(Optional<Web::HTML::CrossProcessId> only_document)
{
    auto& host = focused_navigable_host();
    host.async_select_all(only_document);
}

void ViewImplementation::undo(Optional<Web::HTML::CrossProcessId> only_document)
{
    auto& host = focused_navigable_host();
    host.async_undo(only_document);
}

void ViewImplementation::set_editing_history_state(bool can_undo, bool can_redo)
{
    m_can_undo = can_undo;
    m_can_redo = can_redo;
    did_change_state();
}

void ViewImplementation::redo(Optional<Web::HTML::CrossProcessId> only_document)
{
    auto& host = focused_navigable_host();
    host.async_redo(only_document);
}

void ViewImplementation::find_in_page(Utf16String const& query, CaseSensitivity case_sensitivity)
{
    page().async_find_in_page(query, case_sensitivity == CaseSensitivity::CaseSensitive);
}

void ViewImplementation::find_in_page_next_match()
{
    page().async_find_in_page_next_match();
}

void ViewImplementation::find_in_page_previous_match()
{
    page().async_find_in_page_previous_match();
}

void ViewImplementation::find_in_page_end()
{
    page().async_find_in_page_end();
}

void ViewImplementation::get_source()
{
    if (!can_view_source())
        return;
    page().async_get_source();
}

bool ViewImplementation::can_view_source() const
{
    if (m_page_source_pending)
        return false;
    if (!m_page_source_document_state.has_value())
        return true;
    return traversable().session_history().current_entry().document_state->id != *m_page_source_document_state;
}

void ViewImplementation::did_start_showing_page_source()
{
    m_page_source_pending = true;
    m_page_source_document_state.clear();
    did_change_state();
}

// Only a website the page is showing can be reported, so not a browser page or a page that crashed.
bool ViewImplementation::can_report_website_issue() const
{
    auto url = this->url();
    return (url.scheme() == "http"sv || url.scheme() == "https"sv) && !crash_overlay_active();
}

void ViewImplementation::report_website_issue()
{
    if (can_report_website_issue() && on_request_website_issue_report)
        on_request_website_issue_report();
}

void ViewImplementation::inspect_dom_tree(Function<void(ErrorOr<JsonValue>)> on_complete)
{
    page().async_inspect_dom_tree(m_page_requests.track([on_complete = move(on_complete)](IPC::ReplyOr<String> reply) {
        if (reply.is_error())
            on_complete(IPC::error_from_reply_error(reply.error()));
        else
            on_complete(JsonValue::from_string(reply.value()));
    }));
}

void ViewImplementation::answer_devtools_request(String const& request, DevTools::DevToolsDelegate::OnRequestAnswered on_complete)
{
    page().async_answer_devtools_request(request, m_page_requests.track(IPC::settling(move(on_complete))));
}

void ViewImplementation::inspect_storage(Web::StorageAPI::StorageEndpointType storage_endpoint, DevTools::DevToolsDelegate::OnStorageItemsReceived on_complete)
{
    page().async_inspect_storage(storage_endpoint, m_page_requests.track([on_complete = move(on_complete)](IPC::ReplyOr<JsonValue> reply) {
        if (reply.is_error() || !reply.value().is_array()) {
            on_complete(Error::from_string_literal("Unable to read storage items"));
            return;
        }

        Vector<DevTools::DevToolsDelegate::StorageItem> items;
        reply.value().as_array().for_each([&](auto const& item) {
            if (!item.is_object())
                return;
            auto name = item.as_object().get_string("name"sv);
            auto value = item.as_object().get_string("value"sv);
            if (name.has_value() && value.has_value())
                items.append({ name.release_value(), value.release_value() });
        });
        on_complete(move(items));
    }));
}

void ViewImplementation::inspect_accessibility_tree(DevTools::DevToolsDelegate::OnAccessibilityTreeInspectionComplete on_complete)
{
    page().async_inspect_accessibility_tree(m_page_requests.track([on_complete = move(on_complete)](IPC::ReplyOr<String> reply) {
        if (reply.is_error())
            on_complete(IPC::error_from_reply_error(reply.error()));
        else
            on_complete(JsonValue::from_string(reply.value()));
    }));
}

void ViewImplementation::request_accessibility_tree()
{
    m_accessibility_tree_requested = true;
    page().async_request_accessibility_tree();
}

void ViewImplementation::perform_accessibility_action(i64 node_id, String action, WebView::AccessibilityActionValue value)
{
    if (action != "press"sv && action != "click"sv) {
        page().async_perform_accessibility_action(node_id, move(action), move(value));
        return;
    }

    if (!accepts_input() || traversable().system_visibility_state() != Web::HTML::VisibilityState::Visible)
        return;

    auto host = NonnullRefPtr { page() };
    auto top_level_document_id = traversable().active_document().id();
    auto on_reply = m_accessibility_press_requests.track([this, host, top_level_document_id, sent_at = MonotonicTime::now()](IPC::ReplyOr<Web::HTML::CrossProcessId> reply) {
        if (reply.is_error() || !host->is_open() || traversable().display_page() != host.ptr())
            return;
        if (traversable().active_document().id() != top_level_document_id || !accepts_input()
            || traversable().system_visibility_state() != Web::HTML::VisibilityState::Visible
            || MonotonicTime::now() - sent_at >= longest_user_activation_delivery)
            return;
        if (!host->propagate_user_activation(reply.value()))
            return;
        host->give_user_activation();
        m_external_url_request_policy.allow_next_request();
    });
    host->async_perform_accessibility_press(Web::UniqueNodeID(node_id), move(on_reply));
}

void ViewImplementation::start_point_picker(DevTools::DevToolsDelegate::OnPointPickerEvent on_point_picker_event)
{
    node_picker_cancel();
    m_on_node_picker_event = nullptr;
    clear_highlighted_dom_node();
    m_node_picker_hovered_node_id.clear();
    ++m_node_picker_generation;
    m_node_picker_active = true;
    m_on_point_picker_event = move(on_point_picker_event);
    did_change_state();
}

void ViewImplementation::stop_point_picker()
{
    if (!m_on_point_picker_event)
        return;
    m_on_point_picker_event = nullptr;
    m_node_picker_active = false;
    did_change_state();
}

void ViewImplementation::start_node_picker(DevTools::DevToolsDelegate::OnNodePickerEvent on_node_picker_event)
{
    if (m_on_point_picker_event) {
        node_picker_cancel();
        m_on_point_picker_event = nullptr;
    }
    m_node_picker_active = true;
    m_node_picker_hovered_node_id.clear();
    ++m_node_picker_generation;
    m_on_node_picker_event = move(on_node_picker_event);
    did_change_state();
}

void ViewImplementation::stop_node_picker()
{
    if (!m_node_picker_active || m_on_point_picker_event)
        return;

    clear_node_picker();
    m_node_picker_active = false;
    ++m_node_picker_generation;
    m_on_node_picker_event = nullptr;
    did_change_state();
}

void ViewImplementation::clear_node_picker()
{
    if (m_on_point_picker_event) {
        m_on_point_picker_event({ .type = DevTools::DevToolsDelegate::NodePickerEvent::Type::Hovered, .position = {} });
        return;
    }
    m_node_picker_hovered_node_id.clear();
    clear_highlighted_dom_node();
}

void ViewImplementation::node_picker_hover(Web::DevicePixelPoint position)
{
    request_node_picker_hit_test(NodePickerEventType::Hovered, position);
}

void ViewImplementation::node_picker_pick(Web::DevicePixelPoint position)
{
    request_node_picker_hit_test(NodePickerEventType::Picked, position);
}

void ViewImplementation::node_picker_preview(Web::DevicePixelPoint position)
{
    request_node_picker_hit_test(NodePickerEventType::Previewed, position);
}

void ViewImplementation::node_picker_cancel()
{
    if (!m_node_picker_active)
        return;

    if (m_on_point_picker_event)
        m_on_point_picker_event({ .type = DevTools::DevToolsDelegate::NodePickerEvent::Type::Canceled, .position = {} });
    if (m_on_node_picker_event) {
        m_on_node_picker_event({
            .type = DevTools::DevToolsDelegate::NodePickerEvent::Type::Canceled,
            .node_id = {},
        });
    }
}

void ViewImplementation::request_node_picker_hit_test(NodePickerEventType type, Web::DevicePixelPoint position)
{
    if (!m_node_picker_active)
        return;

    if (m_on_point_picker_event) {
        if (type == NodePickerEventType::Picked)
            ApplicationWebUI::bring_devtools_to_front(m_view_id);
        m_on_point_picker_event({ .type = type, .position = position.to_type<int>() });
        return;
    }

    page().async_get_node_id_at_position(position, m_page_requests.track([this, generation = m_node_picker_generation, type](IPC::ReplyOr<Web::UniqueNodeID> node_id) {
        if (!node_id.is_error() && generation == m_node_picker_generation)
            did_receive_node_picker_hit_test(type, node_id.value());
    }));
}

void ViewImplementation::did_receive_node_picker_hit_test(NodePickerEventType type, Web::UniqueNodeID node_id)
{
    if (type == NodePickerEventType::Hovered) {
        if (node_id == m_node_picker_hovered_node_id.value_or(0))
            return;

        m_node_picker_hovered_node_id = node_id;
        if (node_id == 0) {
            clear_node_picker();
            return;
        }
    } else if (node_id == 0) {
        return;
    }

    if (!m_on_node_picker_event)
        return;

    if (type == NodePickerEventType::Picked)
        ApplicationWebUI::bring_devtools_to_front(m_view_id);
    m_on_node_picker_event({
        .type = type,
        .node_id = node_id,
    });
}

void ViewImplementation::inspect_dom_node(Web::UniqueNodeID node_id, DOMNodeProperties::Type property_type, Optional<Web::CSS::PseudoElement> pseudo_element, JsonValue options, DevTools::DevToolsDelegate::OnDOMNodePropertiesReceived on_complete)
{
    page().async_inspect_dom_node(property_type, node_id, pseudo_element, move(options), m_page_requests.track([property_type, on_complete = move(on_complete)](IPC::ReplyOr<JsonValue> reply) {
        on_complete({ property_type, reply.is_error() ? JsonValue {} : reply.release_value() });
    }));
}

void ViewImplementation::inspect_grid_layouts(Web::UniqueNodeID root_node_id, DevTools::DevToolsDelegate::OnGridLayoutsReceived on_complete)
{
    page().async_inspect_grid_layouts(root_node_id, m_page_requests.track([on_complete = move(on_complete)](IPC::ReplyOr<JsonValue> reply) {
        if (reply.is_error() || !reply.value().is_array())
            on_complete({});
        else
            on_complete(move(reply.value().as_array()));
    }));
}

void ViewImplementation::inspect_current_grid(Web::UniqueNodeID node_id, DevTools::DevToolsDelegate::OnCurrentGridReceived on_complete)
{
    page().async_inspect_current_grid(node_id, m_page_requests.track([on_complete = move(on_complete)](IPC::ReplyOr<JsonValue> reply) {
        if (reply.is_error() || !reply.value().is_object())
            on_complete({});
        else
            on_complete(move(reply.value().as_object()));
    }));
}

void ViewImplementation::inspect_current_flexbox(Web::UniqueNodeID node_id, bool only_look_at_parents, DevTools::DevToolsDelegate::OnCurrentFlexboxReceived on_complete)
{
    page().async_inspect_current_flexbox(node_id, only_look_at_parents, m_page_requests.track([on_complete = move(on_complete)](IPC::ReplyOr<JsonValue> reply) {
        if (reply.is_error() || !reply.value().is_object())
            on_complete({});
        else
            on_complete(move(reply.value().as_object()));
    }));
}

void ViewImplementation::inspect_indexed_databases(Web::IndexedDB::InspectionRequest request, String const& host, JsonValue names, JsonValue options, DevTools::DevToolsDelegate::OnIndexedDBInspectionComplete on_complete)
{
    page().async_inspect_indexed_databases(request, host, move(names), move(options), m_page_requests.track([on_complete = move(on_complete)](IPC::ReplyOr<JsonValue> reply) {
        if (reply.is_error() || !reply.value().is_object())
            on_complete(Error::from_string_literal("IndexedDB operation failed"));
        else
            on_complete(move(reply.value().as_object()));
    }));
}

void ViewImplementation::retrieve_devtools_sources(DevTools::DevToolsDelegate::OnSourcesReceived on_complete)
{
    page().async_list_devtools_sources(m_page_requests.track(IPC::settling(move(on_complete))));
}

void ViewImplementation::request_devtools_source(Web::HTML::ScriptRegistryIdentifier const& source_id, DevTools::DevToolsDelegate::OnSourceReceived on_complete)
{
    page().async_request_devtools_source(source_id, m_page_requests.track([on_complete = move(on_complete)](IPC::ReplyOr<Optional<Web::HTML::ScriptRegistryContent>> reply) {
        if (reply.is_error() || !reply.value().has_value())
            on_complete(Error::from_string_literal("Unable to locate source"));
        else
            on_complete(reply.value().release_value());
    }));
}

void ViewImplementation::attach_debugger(DevTools::DevToolsDelegate::OnDebuggerPaused on_paused, DevTools::DevToolsDelegate::OnDebuggerResumed on_resumed)
{
    on_debugger_paused = move(on_paused);
    on_debugger_resumed = move(on_resumed);
    m_debugger_is_attached = true;
    page().async_attach_debugger();
}

static bool page_is_privileged(WebContentPage const& page)
{
    auto const& key = page.client().isolation_key();
    return key.has_value() && key->is_privileged();
}

void ViewImplementation::send_debugger_state_to_page(WebContentPage& page)
{
    if (!m_debugger_is_attached)
        return;
    // NB: The tools of a website may not follow the tab to such a page, and breakpoints can have code to run in it. A
    //     client that may follow attaches the debugger again once the tab displays the page.
    if (page_is_privileged(page))
        return;

    page.async_attach_debugger();
    if (m_debugger_configuration.has_value())
        page.async_configure_debugger(*m_debugger_configuration);
    for (auto const& [url, state] : m_debugger_blackboxing) {
        if (!state.fully_blackboxed) {
            page.async_update_debugger_blackboxing(url, state.blackboxed_ranges, DebuggerBlackboxingOperation::Blackbox);
            continue;
        }
        page.async_update_debugger_blackboxing(url, {}, DebuggerBlackboxingOperation::Blackbox);
        if (!state.unblackboxed_ranges.is_empty())
            page.async_update_debugger_blackboxing(url, state.unblackboxed_ranges, DebuggerBlackboxingOperation::Unblackbox);
    }
    for (auto const& breakpoint : m_debugger_breakpoints) {
        // NB: The same source has another ID in another page, where only its name can find it.
        if (breakpoint.location.filename.is_empty())
            continue;
        auto location = breakpoint.location;
        location.source_id = {};
        page.async_set_debugger_breakpoint(move(location), breakpoint.options, m_debugger_requests.track([](IPC::ReplyOr<bool>) { }));
    }
}

void ViewImplementation::configure_debugger(DebuggerConfiguration configuration)
{
    m_debugger_configuration = configuration;
    page().async_configure_debugger(configuration);
}

void ViewImplementation::detach_debugger()
{
    m_debugger_is_attached = false;
    m_debugger_requests.cancel_all();
    m_debugger_configuration.clear();
    m_debugger_breakpoints.clear();
    m_debugger_blackboxing.clear();
    m_is_leaving_paused_page = false;
    on_debugger_paused = nullptr;
    on_debugger_resumed = nullptr;

    // NB: A page that was to host a document of the tab can have the debugger too, even if it never came to display it.
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (auto page = client.page_for_traversable(traversable()))
            page->async_detach_debugger();
        return IterationDecision::Continue;
    });
}

void ViewImplementation::interrupt_debugger()
{
    page().async_interrupt_debugger();
}

void ViewImplementation::resume_debugger(DebuggerResumeMode mode)
{
    page().async_resume_debugger(mode);
}

void ViewImplementation::cancel_page_requests()
{
    ++m_context_menu_request_id;
    auto awaiting_crash = move(m_webdriver_commands_awaiting_crash);
    m_accessibility_press_requests.cancel_all();
    m_page_requests.cancel_all();
    m_debugger_requests.cancel_all();
    for (auto command_id : awaiting_crash) {
        if (all_views().contains(m_view_id))
            complete_webdriver_input_command(command_id, Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::UnknownError, "WebContent was replaced while executing the command"sv));
        else
            complete_webdriver_input_command(command_id, Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::NoSuchWindow, "Window closed while executing the command"sv));
    }
}

void ViewImplementation::leave_paused_page()
{
    if (!m_debugger_paused)
        return;
    m_is_leaving_paused_page = true;
    resume_debugger(DebuggerResumeMode::Continue);
}

void ViewImplementation::did_pause_debugger(Badge<WebContentPage>, DebuggerPause pause)
{
    if (m_is_leaving_paused_page) {
        resume_debugger(DebuggerResumeMode::Continue);
        return;
    }
    set_debugger_paused(true);
    // A step ends in a pause too, and the user may watch its effect in the page.
    if (pause.reason != DebuggerPauseReason::ResumeLimit)
        ApplicationWebUI::bring_devtools_to_front(m_view_id);
    if (on_debugger_paused)
        on_debugger_paused(move(pause));
}

void ViewImplementation::did_resume_debugger(Badge<WebContentPage>)
{
    // NB: Nobody has heard of the pauses that the page is not to make any more.
    auto was_unheard_of = m_is_leaving_paused_page && !m_debugger_paused;
    set_debugger_paused(false);
    if (on_debugger_resumed && !was_unheard_of)
        on_debugger_resumed();
}

void ViewImplementation::did_request_cursor_change(Badge<WebContentPage>, Gfx::Cursor cursor)
{
    m_page_cursor = move(cursor);
    apply_cursor();
}

void ViewImplementation::did_enter_tooltip_area(Badge<WebContentPage>, ByteString title)
{
    m_page_tooltip = move(title);
    apply_tooltip();
}

void ViewImplementation::did_leave_tooltip_area(Badge<WebContentPage>)
{
    m_page_tooltip.clear();
    apply_tooltip();
}

// Returns the action of the button that the event activated.
template<typename Action, typename ButtonsForViewport>
Optional<Action> ViewImplementation::handle_ui_overlay_mouse_event(Compositing::OverlayPointerState<Action>& pointer_state, Web::MouseEvent const& event, ButtonsForViewport const& buttons_for_viewport)
{
    auto overlay_position = ui_overlay_position(event.position);
    auto buttons = buttons_for_viewport(overlay_position.viewport_size, overlay_position.device_pixel_ratio);
    auto outcome = pointer_state.handle_mouse_event(event, Compositing::overlay_action_at(buttons, overlay_position.position));
    if (outcome.hover_changed) {
        update_ui_overlays();
        apply_cursor();
        apply_tooltip();
    }
    return outcome.activated_action;
}

void ViewImplementation::apply_cursor()
{
    if (on_cursor_change)
        on_cursor_change(is_ui_overlay_hovered() ? Gfx::Cursor { Gfx::StandardCursor::Hand } : m_page_cursor);
}

static StringView paused_debugger_overlay_action_tooltip(Compositing::PausedDebuggerOverlayAction action)
{
    switch (action) {
    case Compositing::PausedDebuggerOverlayAction::StepOver:
        return "Step over"sv;
    case Compositing::PausedDebuggerOverlayAction::Continue:
        return "Resume"sv;
    }
    VERIFY_NOT_REACHED();
}

static StringView picture_in_picture_control_tooltip(Compositing::PictureInPictureControl control)
{
    switch (control) {
    case Compositing::PictureInPictureControl::BackToTab:
        return "Back to tab"sv;
    case Compositing::PictureInPictureControl::Close:
        return "Close"sv;
    }
    VERIFY_NOT_REACHED();
}

void ViewImplementation::apply_tooltip()
{
    auto tooltip = m_page_tooltip;
    if (auto action = m_debugger_overlay_pointer_state.hovered_action(); action.has_value())
        tooltip = paused_debugger_overlay_action_tooltip(*action);
    if (auto control = m_picture_in_picture_controls_pointer_state.hovered_action(); control.has_value())
        tooltip = picture_in_picture_control_tooltip(*control);

    if (tooltip.has_value()) {
        if (on_enter_tooltip_area)
            on_enter_tooltip_area(*tooltip);
    } else if (on_leave_tooltip_area) {
        on_leave_tooltip_area();
    }
}

void ViewImplementation::set_debugger_paused(bool paused)
{
    if (m_debugger_paused == paused)
        return;

    m_debugger_paused = paused;
    if (!paused) {
        m_debugger_overlay_pointer_state.reset();
        apply_cursor();
        apply_tooltip();
    }
    update_ui_overlays();
}

// The compositor draws the controls and the view handles them, rather than the page, so that they work whatever the
// page does.
// FIXME: Expose the controls to accessibility clients, which only see the page's tree.
void ViewImplementation::enable_picture_in_picture_controls()
{
    m_has_picture_in_picture_controls = true;

    // The same delay as the page's media controls.
    static constexpr int hide_delay_ms = 1000;
    m_picture_in_picture_controls_hide_timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(hide_delay_ms), [this] {
        if (!m_picture_in_picture_controls_pointer_state.hovered_action().has_value())
            set_picture_in_picture_controls_shown(false);
    });

    update_ui_overlays();
}

// Returns whether the event was the controls', which the page then never sees.
bool ViewImplementation::handle_picture_in_picture_controls_mouse_event(Web::MouseEvent const& event)
{
    // A cancelled press counts as the pointer leaving the controls, as it does for the page.
    Optional<Web::MouseEvent> leave_for_cancel;
    if (event.type == Web::MouseEvent::Type::MouseCancel) {
        leave_for_cancel = event.clone_without_browser_data();
        leave_for_cancel->type = Web::MouseEvent::Type::MouseLeave;
    }
    auto const& controls_event = leave_for_cancel.has_value() ? *leave_for_cancel : event;

    if (controls_event.type == Web::MouseEvent::Type::MouseMove) {
        set_picture_in_picture_controls_shown(true);
        m_picture_in_picture_controls_hide_timer->restart();
    } else if (controls_event.type == Web::MouseEvent::Type::MouseLeave) {
        m_picture_in_picture_controls_hide_timer->stop();
        set_picture_in_picture_controls_shown(false);
    }

    if (event.type == Web::MouseEvent::Type::MouseDown && !picture_in_picture_controls_are_shown())
        return false;

    // A control is in use while it is hovered, and for the rest of a press on it, as the page sees none of that press.
    auto& pointer_state = m_picture_in_picture_controls_pointer_state;
    auto controls_in_use = [&] { return pointer_state.hovered_action().has_value() || pointer_state.is_pressing(); };
    auto was_pressing = pointer_state.is_pressing();
    auto was_in_use = controls_in_use();
    auto activated_control = handle_ui_overlay_mouse_event(pointer_state, controls_event, [](Gfx::IntSize viewport_size, double device_pixel_ratio) {
        return Compositing::picture_in_picture_controls_geometry(viewport_size, device_pixel_ratio).buttons();
    });
    if (auto is_in_use = controls_in_use(); is_in_use != was_in_use)
        page().async_set_picture_in_picture_window_controls_in_use(is_in_use);
    if (activated_control.has_value() && on_picture_in_picture_control_activated)
        on_picture_in_picture_control_activated(*activated_control);

    // The page still learns that the pointer left, even during a press on a control.
    if (event.type == Web::MouseEvent::Type::MouseLeave)
        return false;
    return was_pressing || pointer_state.is_pressing();
}

void ViewImplementation::set_picture_in_picture_controls_shown(bool shown)
{
    if (m_picture_in_picture_controls_shown == shown)
        return;

    m_picture_in_picture_controls_shown = shown;
    update_ui_overlays();
}

// The controls show while the player's own controls do, as the player's stay shown while the controls are in use, so
// that the two fade together. The page can only keep the controls up, which then still show and work without it.
void ViewImplementation::did_change_picture_in_picture_player_controls_visibility(Badge<WebContentPage>, bool shown)
{
    if (m_picture_in_picture_player_controls_shown == shown)
        return;

    m_picture_in_picture_player_controls_shown = shown;
    if (m_has_picture_in_picture_controls)
        update_ui_overlays();
}

// The compositor draws the browser's overlays over the frame it presents, at the pixel ratio it painted the frame at,
// and the frame may be scaled to fit the view.
ViewImplementation::UIOverlayPosition ViewImplementation::ui_overlay_position(Web::DevicePixelPoint position) const
{
    auto view_size = viewport_size().to_type<int>();
    auto view_position = position.to_type<int>();
    auto frame = m_backing_stores->displayed_frame();
    if (!frame.has_value() || frame->size.is_empty())
        return { view_position, view_size, m_device_pixel_ratio };
    if (!m_scales_frames_to_fit || frame->size == view_size)
        return { view_position, frame->size, frame->device_pixel_ratio };

    auto fitted_frame = rect_fitting_frame(frame->size, view_size);
    if (fitted_frame.is_empty())
        return { view_position, view_size, m_device_pixel_ratio };

    return {
        .position = {
            (view_position.x() - fitted_frame.x()) * frame->size.width() / fitted_frame.width(),
            (view_position.y() - fitted_frame.y()) * frame->size.height() / fitted_frame.height(),
        },
        .viewport_size = frame->size,
        .device_pixel_ratio = frame->device_pixel_ratio,
    };
}

void ViewImplementation::update_ui_overlays()
{
    Compositing::UIOverlays overlays;
    if (m_debugger_paused) {
        overlays.paused_debugger = Compositing::PausedDebuggerOverlayState {
            .font_family = Application::the().ui_font_family(),
            .hovered_action = m_debugger_overlay_pointer_state.hovered_action(),
        };
    }
    if (m_has_picture_in_picture_controls) {
        overlays.picture_in_picture_controls = Compositing::PictureInPictureControlsState {
            .shown = picture_in_picture_controls_are_shown(),
            .hovered_control = m_picture_in_picture_controls_pointer_state.hovered_action(),
        };
    }
    auto window_shows_layers = Application::the().shows_compositor_layers();
    if (!window_shows_layers) {
        m_ids_of_hidden_compositor_layers.clear();
        m_ids_of_selected_compositor_layers.clear();
        m_id_of_hovered_compositor_layer.clear();
    }
    if (window_shows_layers || m_on_compositor_layers_for_devtools) {
        auto const& options = m_compositor_layers_options_of_devtools;
        auto shows_borders = window_shows_layers || options.shows_borders;
        auto append_missing = [](Vector<u64>& ids, Vector<u64> const& more_ids) {
            for (auto id : more_ids) {
                if (!ids.contains_slow(id))
                    ids.append(id);
            }
        };
        auto hidden_layer_ids = m_ids_of_hidden_compositor_layers;
        append_missing(hidden_layer_ids, options.hidden_layer_ids);
        auto selected_layer_ids = m_ids_of_selected_compositor_layers;
        if (options.shows_borders || options.shows_tiles)
            append_missing(selected_layer_ids, options.selected_layer_ids);
        overlays.compositor_layers = Compositing::CompositorLayersOverlayState {
            .font_family = Application::the().ui_font_family(),
            .hidden_layer_ids = move(hidden_layer_ids),
            .selected_layer_ids = move(selected_layer_ids),
            .hovered_layer_id = m_id_of_hovered_compositor_layer.has_value() ? m_id_of_hovered_compositor_layer : options.hovered_layer_id,
            .raster_count_reset_generation = m_compositor_layer_raster_count_reset_generation,
            .shows_borders = shows_borders,
            .shows_tiles = options.shows_tiles,
            .flashes_rastered_tiles = window_shows_layers || options.flashes_rastered_tiles,
            .ids_of_layers_described_with_tiles = options.selected_layer_ids,
            // The window calls the layers what the compositor does.
            .layer_names = window_shows_layers ? Vector<Compositing::CompositorLayerName> {} : options.layer_names,
        };
    } else {
        m_latest_compositor_layers.clear();
        m_owners_of_visual_context_nodes = {};
    }
    Application::the().update_compositor_ui_overlays(page().compositor_context_id(), overlays);
}

void ViewImplementation::listen_for_compositor_layers(DevTools::DevToolsDelegate::OnCompositorLayers on_compositor_layers)
{
    m_on_compositor_layers_for_devtools = move(on_compositor_layers);
    m_compositor_layers_options_of_devtools = {};
    update_ui_overlays();
    // The compositor says nothing of layers that did not change since it described them to the window that shows them.
    tell_of_compositor_layers_with_owners_of_nodes();
}

void ViewImplementation::stop_listening_for_compositor_layers()
{
    m_on_compositor_layers_for_devtools = nullptr;
    m_compositor_layers_options_of_devtools = {};
    update_ui_overlays();
}

void ViewImplementation::set_compositor_layers_options(DevTools::DevToolsDelegate::CompositorLayersOptions options)
{
    if (!m_on_compositor_layers_for_devtools)
        return;
    // NB: The names come from the page of the tools or a remote client. The compositor has a name of its own for a layer.
    options.layer_names.remove_all_matching([](auto const& layer) {
        return layer.name.bytes().size() > Compositing::MAXIMUM_COMPOSITOR_LAYER_NAME_SIZE;
    });
    m_compositor_layers_options_of_devtools = move(options);
    update_ui_overlays();
}

static ErrorOr<Optional<DevTools::DevToolsDelegate::CompositorLayerPicture>> encode_picture_of_layer(Gfx::ShareableBitmap const& picture, Gfx::IntRect const& rect, u32 maximum_size)
{
    auto const* bitmap = picture.bitmap();
    if (!bitmap)
        return OptionalNone {};
    if (static_cast<u32>(bitmap->width()) > maximum_size || static_cast<u32>(bitmap->height()) > maximum_size)
        return Error::from_string_literal("The picture is larger than asked for");
    Gfx::PNGWriter::Options options;
    options.compression = Gfx::PNGCompression::Fast;
    auto png = TRY(Gfx::PNGWriter::encode(*bitmap, options));
    return DevTools::DevToolsDelegate::CompositorLayerPicture {
        .rect = rect,
        .size = bitmap->size(),
        .png_as_base64 = TRY(encode_base64(png)),
    };
}

void ViewImplementation::take_compositor_layer_picture(u64 layer_id, u32 maximum_size, DevTools::DevToolsDelegate::OnCompositorLayerPicture on_picture)
{
    if (!m_on_compositor_layers_for_devtools) {
        on_picture(Error::from_string_literal("The layers are not shown"));
        return;
    }
    Application::the().take_compositor_layer_picture(page().compositor_context_id(), layer_id, maximum_size, [maximum_size, on_picture = move(on_picture)](Optional<Gfx::ShareableBitmap> picture, Gfx::IntRect rect) {
        if (!picture.has_value()) {
            on_picture(OptionalNone {});
            return;
        }
        on_picture(encode_picture_of_layer(*picture, rect, maximum_size));
    });
}

void ViewImplementation::set_compositor_layer_hidden(u64 layer_id, bool hidden)
{
    if (hidden == m_ids_of_hidden_compositor_layers.contains_slow(layer_id))
        return;
    if (hidden)
        m_ids_of_hidden_compositor_layers.append(layer_id);
    else
        m_ids_of_hidden_compositor_layers.remove_first_matching([&](auto id) { return id == layer_id; });
    update_ui_overlays();
}

void ViewImplementation::set_selected_compositor_layers(Vector<u64> layer_ids)
{
    if (m_ids_of_selected_compositor_layers == layer_ids)
        return;
    m_ids_of_selected_compositor_layers = move(layer_ids);
    update_ui_overlays();
}

void ViewImplementation::set_hovered_compositor_layer(Optional<u64> layer_id)
{
    if (m_id_of_hovered_compositor_layer == layer_id)
        return;
    m_id_of_hovered_compositor_layer = layer_id;
    update_ui_overlays();
}

void ViewImplementation::show_only_compositor_layers(Vector<u64> const& layer_ids)
{
    if (!m_latest_compositor_layers.has_value())
        return;
    m_ids_of_hidden_compositor_layers.clear();
    for (auto const& layer : m_latest_compositor_layers->layers) {
        if (!layer_ids.contains_slow(layer.id))
            m_ids_of_hidden_compositor_layers.append(layer.id);
    }
    update_ui_overlays();
}

void ViewImplementation::show_all_compositor_layers()
{
    if (m_ids_of_hidden_compositor_layers.is_empty())
        return;
    m_ids_of_hidden_compositor_layers.clear();
    update_ui_overlays();
}

void ViewImplementation::reset_compositor_layer_raster_counts()
{
    ++m_compositor_layer_raster_count_reset_generation;
    update_ui_overlays();
}

template<typename Callback>
static void for_each_node_with_owner(Compositing::CompositorLayersDescription& layers, Callback callback)
{
    for (auto& layer : layers.layers) {
        for (auto& node : layer.nodes)
            callback(node.node, node.owner);
    }
    for (auto& group : layers.effect_groups)
        callback(Web::CompositorLayerNode { .kind = Web::CompositorLayerNodeKind::Effect, .id = group.effect_node_index }, group.owner);
}

void ViewImplementation::did_update_compositor_layers(Badge<WebContentPage>, Compositing::CompositorLayersDescription const& layers)
{
    auto describes_layer = [&](u64 id) {
        return layers.layers.contains([&](auto const& layer) { return layer.id == id; });
    };
    // A layer the compositor no longer keeps would stay hidden or selected unseen if it ever came back under the same id,
    // so the compositor forgets it too.
    auto forgets_layers = false;
    auto& options = m_compositor_layers_options_of_devtools;
    for (auto* ids : { &m_ids_of_hidden_compositor_layers, &m_ids_of_selected_compositor_layers, &options.hidden_layer_ids, &options.selected_layer_ids })
        forgets_layers |= ids->remove_all_matching([&](auto id) { return !describes_layer(id); });
    for (auto* id : { &m_id_of_hovered_compositor_layer, &options.hovered_layer_id }) {
        if (id->has_value() && !describes_layer(**id)) {
            id->clear();
            forgets_layers = true;
        }
    }
    if (forgets_layers)
        update_ui_overlays();

    m_latest_compositor_layers = layers;

    // The page names the elements of the nodes of its tree only while it holds the tree the compositor composites.
    auto& owners = m_owners_of_visual_context_nodes;
    if (owners.structural_epoch != layers.visual_context_tree_structural_epoch) {
        owners = {};
        owners.structural_epoch = layers.visual_context_tree_structural_epoch;
    }
    // NB: The page chooses the ids of its canvases, videos and nested contexts, and can name others in each frame.
    HashTable<Web::CompositorLayerNode> nodes_named;
    for_each_node_with_owner(*m_latest_compositor_layers, [&](auto const& node, auto const&) { nodes_named.set(node); });
    owners.owner_by_node.remove_all_matching([&](auto const& node, auto const&) { return !nodes_named.contains(node); });
    owners.nodes_asked.remove_all_matching([&](auto const& node) { return !nodes_named.contains(node); });

    Vector<Web::CompositorLayerNode> nodes;
    for_each_node_with_owner(*m_latest_compositor_layers, [&](auto const& node, auto const&) {
        if (owners.owner_by_node.contains(node) || owners.nodes_asked.contains(node))
            return;
        owners.nodes_asked.set(node);
        nodes.append(node);
    });
    if (!nodes.is_empty()) {
        page().async_describe_owners_of_visual_context_nodes(nodes, m_page_requests.track([this, epoch = owners.structural_epoch, nodes](IPC::ReplyOr<Messages::WebContentServer::DescribeOwnersOfVisualContextNodesResponse> reply) {
            auto& owners = m_owners_of_visual_context_nodes;
            if (owners.structural_epoch != epoch)
                return;
            if (!reply.is_error() && reply.value().owners().size() != nodes.size()) {
                page().client().did_misbehave("describe_owners_of_visual_context_nodes"sv, "an owner for each node asked of"sv);
                return;
            }

            // Ask again with the next layers if the page described a different tree.
            auto describes_tree_of_layers = !reply.is_error() && reply.value().structural_epoch() == epoch;
            for (size_t i = 0; i < nodes.size(); ++i) {
                // The layers may not name the node any more.
                if (owners.nodes_asked.remove(nodes[i]) && describes_tree_of_layers)
                    owners.owner_by_node.set(nodes[i], reply.value().owners()[i]);
            }
            if (describes_tree_of_layers)
                tell_of_compositor_layers_with_owners_of_nodes();
        }));
    }

    tell_of_compositor_layers_with_owners_of_nodes();
}

void ViewImplementation::tell_of_compositor_layers_with_owners_of_nodes()
{
    if (!m_latest_compositor_layers.has_value())
        return;
    auto layers = *m_latest_compositor_layers;
    for_each_node_with_owner(layers, [&](auto const& node, auto& owner) {
        if (auto owner_of_node = m_owners_of_visual_context_nodes.owner_by_node.get(node); owner_of_node.has_value())
            owner = *owner_of_node;
    });
    layers.device_pixels_per_css_pixel = device_pixel_ratio() * zoom_level();
    if (on_compositor_layers_change && Application::the().shows_compositor_layers())
        on_compositor_layers_change(layers);
    if (m_on_compositor_layers_for_devtools)
        m_on_compositor_layers_for_devtools(layers);
}

void ViewImplementation::update_debugger_blackboxing(Utf16String url, Vector<DebuggerBlackboxRange> ranges, DebuggerBlackboxingOperation operation)
{
    auto& state = m_debugger_blackboxing.ensure(url);
    state.update(ranges, operation);
    if (state.is_empty())
        m_debugger_blackboxing.remove(url);
    page().async_update_debugger_blackboxing(move(url), move(ranges), operation);
}

void ViewImplementation::set_debugger_breakpoint(DebuggerBreakpointLocation location, DebuggerBreakpointOptions options, DevTools::DevToolsDelegate::OnDebuggerBreakpointOperationComplete on_complete)
{
    page().async_set_debugger_breakpoint(location, options, m_debugger_requests.track([this, location, options, on_complete = move(on_complete)](IPC::ReplyOr<bool> reply) mutable {
        // NB: If the page went away meanwhile, the next one still gets a breakpoint that it can find the source of.
        auto is_for_next_page = reply.is_error() && m_debugger_is_attached && !location.filename.is_empty();
        if (reply.is_error() && !is_for_next_page) {
            on_complete(IPC::error_from_reply_error(reply.error()));
            return;
        }
        if (!reply.is_error() && !reply.value()) {
            on_complete(Error::from_string_literal("Debugger breakpoint operation failed"));
            return;
        }
        m_debugger_breakpoints.remove_all_matching([&](auto const& breakpoint) {
            return breakpoint.location.represents_same_breakpoint_as(location);
        });
        m_debugger_breakpoints.append({ move(location), move(options) });
        on_complete({});
    }));
}

void ViewImplementation::remove_debugger_breakpoint(DebuggerBreakpointLocation location, DevTools::DevToolsDelegate::OnDebuggerBreakpointOperationComplete on_complete)
{
    m_debugger_breakpoints.remove_all_matching([&](auto const& breakpoint) {
        return breakpoint.location.represents_same_breakpoint_as(location);
    });
    page().async_remove_debugger_breakpoint(move(location), m_debugger_requests.track([on_complete = move(on_complete)](IPC::ReplyOr<bool> reply) {
        if (reply.is_error())
            on_complete(IPC::error_from_reply_error(reply.error()));
        else if (!reply.value())
            on_complete(Error::from_string_literal("Debugger breakpoint operation failed"));
        else
            on_complete({});
    }));
}

void ViewImplementation::retrieve_debugger_environments(u64 frame_id, DevTools::DevToolsDelegate::OnDebuggerEnvironmentsReceived on_complete)
{
    page().async_get_debugger_environments(frame_id, m_debugger_requests.track([on_complete = move(on_complete)](IPC::ReplyOr<Messages::WebContentServer::GetDebuggerEnvironmentsResponse> reply) {
        if (reply.is_error())
            on_complete(IPC::error_from_reply_error(reply.error()));
        else if (reply.value().error().has_value())
            on_complete(Error::from_string_view(reply.value().error()->bytes_as_string_view()));
        else
            on_complete(reply.value().take_environments());
    }));
}

void ViewImplementation::evaluate_javascript_in_debugger_frame(u64 frame_id, String const& source_text, DevTools::DevToolsDelegate::OnDebuggerEvaluationComplete on_complete)
{
    page().async_evaluate_javascript_in_debugger_frame(frame_id, Utf16String::from_utf8(source_text), m_debugger_requests.track([on_complete = move(on_complete)](IPC::ReplyOr<Messages::WebContentServer::EvaluateJavascriptInDebuggerFrameResponse> reply) {
        if (reply.is_error())
            on_complete("WebContent process was replaced"_string);
        else if (reply.value().error().has_value())
            on_complete(reply.value().take_error().release_value());
        else
            on_complete(reply.value().take_result());
    }));
}

void ViewImplementation::retrieve_debugger_object_properties(u64 object_id, DebuggerObjectScope scope, DevTools::DevToolsDelegate::OnDebuggerObjectPropertiesReceived on_complete)
{
    page().async_get_debugger_object_properties(object_id, scope, m_debugger_requests.track([on_complete = move(on_complete)](IPC::ReplyOr<Messages::WebContentServer::GetDebuggerObjectPropertiesResponse> reply) {
        if (reply.is_error())
            on_complete("WebContent process was replaced"_string);
        else if (reply.value().error().has_value())
            on_complete(reply.value().take_error().release_value());
        else
            on_complete(reply.value().take_properties());
    }));
}

void ViewImplementation::retrieve_debugger_source_positions(Web::HTML::ScriptRegistryIdentifier source_id, DevTools::DevToolsDelegate::OnDebuggerSourcePositionsReceived on_complete)
{
    page().async_get_debugger_source_positions(source_id, m_debugger_requests.track(IPC::settling(move(on_complete))));
}

void ViewImplementation::complete_js_console_input(String const& input, DevTools::DevToolsDelegate::OnConsoleInputCompleted on_complete)
{
    page().async_complete_js_console_input(input, m_page_requests.track([on_complete = move(on_complete)](IPC::ReplyOr<Messages::WebContentServer::CompleteJsConsoleInputResponse> reply) {
        if (reply.is_error())
            on_complete(DevTools::DevToolsDelegate::ConsoleInputCompletion {});
        else
            on_complete(DevTools::DevToolsDelegate::ConsoleInputCompletion { reply.value().take_matches(), reply.value().take_match_prop() });
    }));
}

void ViewImplementation::resolve_dom_node_url(Optional<Web::UniqueNodeID> node_id, String const& url, DevTools::DevToolsDelegate::OnResolvedURLReceived on_complete)
{
    page().async_resolve_dom_node_url(node_id, url, m_page_requests.track(IPC::settling(move(on_complete))));
}

void ViewImplementation::clear_inspected_dom_node()
{
    page().async_clear_inspected_dom_node();
}

void ViewImplementation::highlight_dom_node(Web::UniqueNodeID node_id, Optional<Web::CSS::PseudoElement> pseudo_element)
{
    page().async_highlight_dom_node(node_id, pseudo_element);
}

void ViewImplementation::clear_highlighted_dom_node()
{
    highlight_dom_node(0, {});
}

void ViewImplementation::highlight_flexbox(Web::UniqueNodeID node_id, JsonValue options)
{
    page().async_highlight_flexbox(node_id, move(options));
}

void ViewImplementation::clear_flexbox_highlight(Web::UniqueNodeID node_id)
{
    page().async_clear_flexbox_highlight(node_id);
}

void ViewImplementation::highlight_grid(Web::UniqueNodeID node_id, JsonValue options)
{
    page().async_highlight_grid(node_id, move(options));
}

void ViewImplementation::clear_grid_highlight(Web::UniqueNodeID node_id)
{
    page().async_clear_grid_highlight(node_id);
}

void ViewImplementation::listen_for_dom_changes(Function<void(String)> on_changes)
{
    on_dom_changes_received = move(on_changes);
    page().async_set_listen_for_dom_changes(true);
}

void ViewImplementation::stop_listening_for_dom_changes()
{
    on_dom_changes_received = nullptr;
    page().async_set_listen_for_dom_changes(false);
}

void ViewImplementation::did_connect_devtools_client()
{
    m_devtools_connected = true;
    did_change_activity();
    page().async_set_has_devtools_client(true);
}

void ViewImplementation::start_sending_console_output(bool messages, bool errors)
{
    m_devtools_takes_console_messages |= messages;
    m_devtools_takes_console_errors |= errors;
    page().async_start_sending_console_output(messages, errors);
}

void ViewImplementation::did_disconnect_devtools_client()
{
    m_devtools_connected = false;
    m_devtools_takes_console_messages = false;
    m_devtools_takes_console_errors = false;
    page().async_set_has_devtools_client(false);
}

void ViewImplementation::get_dom_node_inner_html(Web::UniqueNodeID node_id, DevTools::DevToolsDelegate::OnDOMNodeHTMLReceived on_complete)
{
    page().async_get_dom_node_inner_html(node_id, m_page_requests.track(IPC::settling(move(on_complete))));
}

void ViewImplementation::get_dom_node_outer_html(Web::UniqueNodeID node_id, DevTools::DevToolsDelegate::OnDOMNodeHTMLReceived on_complete)
{
    page().async_get_dom_node_outer_html(node_id, m_page_requests.track(IPC::settling(move(on_complete))));
}

void ViewImplementation::set_dom_node_outer_html(Web::UniqueNodeID node_id, String const& html, Function<void(IPC::ReplyOr<Optional<Web::UniqueNodeID>>)> on_complete)
{
    page().async_set_dom_node_outer_html(node_id, html, m_page_requests.track(move(on_complete)));
}

void ViewImplementation::set_dom_node_text(Web::UniqueNodeID node_id, String const& text, Function<void(IPC::ReplyOr<Optional<Web::UniqueNodeID>>)> on_complete)
{
    page().async_set_dom_node_text(node_id, text, m_page_requests.track(move(on_complete)));
}

void ViewImplementation::set_dom_node_tag(Web::UniqueNodeID node_id, Utf16FlyString const& name, Function<void(IPC::ReplyOr<Optional<Web::UniqueNodeID>>)> on_complete)
{
    page().async_set_dom_node_tag(node_id, name, m_page_requests.track(move(on_complete)));
}

void ViewImplementation::add_dom_node_attributes(Web::UniqueNodeID node_id, ReadonlySpan<Attribute> attributes, Function<void(IPC::ReplyOr<Optional<Web::UniqueNodeID>>)> on_complete)
{
    page().async_add_dom_node_attributes(node_id, attributes, m_page_requests.track(move(on_complete)));
}

void ViewImplementation::replace_dom_node_attribute(Web::UniqueNodeID node_id, Utf16FlyString const& name, ReadonlySpan<Attribute> replacement_attributes, Function<void(IPC::ReplyOr<Optional<Web::UniqueNodeID>>)> on_complete)
{
    page().async_replace_dom_node_attribute(node_id, name, replacement_attributes, m_page_requests.track(move(on_complete)));
}

void ViewImplementation::create_child_element(Web::UniqueNodeID node_id, Function<void(IPC::ReplyOr<Optional<Web::UniqueNodeID>>)> on_complete)
{
    page().async_create_child_element(node_id, m_page_requests.track(move(on_complete)));
}

void ViewImplementation::insert_dom_node_before(Web::UniqueNodeID node_id, Web::UniqueNodeID parent_node_id, Optional<Web::UniqueNodeID> sibling_node_id, Function<void(IPC::ReplyOr<Optional<Web::UniqueNodeID>>)> on_complete)
{
    page().async_insert_dom_node_before(node_id, parent_node_id, sibling_node_id, m_page_requests.track(move(on_complete)));
}

void ViewImplementation::clone_dom_node(Web::UniqueNodeID node_id, Function<void(IPC::ReplyOr<Optional<Web::UniqueNodeID>>)> on_complete)
{
    page().async_clone_dom_node(node_id, m_page_requests.track(move(on_complete)));
}

void ViewImplementation::remove_dom_node(Web::UniqueNodeID node_id, Function<void(IPC::ReplyOr<Optional<Web::UniqueNodeID>>)> on_complete)
{
    page().async_remove_dom_node(node_id, m_page_requests.track(move(on_complete)));
}

void ViewImplementation::list_style_sheets(DevTools::DevToolsDelegate::OnStyleSheetsReceived on_complete)
{
    page().async_list_style_sheets(m_page_requests.track(IPC::settling(move(on_complete))));
}

void ViewImplementation::request_style_sheet_source(Web::CSS::StyleSheetIdentifier const& identifier, DevTools::DevToolsDelegate::OnStyleSheetSourceReceived on_complete)
{
    page().async_request_style_sheet_source(identifier, m_page_requests.track([on_complete = move(on_complete)](IPC::ReplyOr<Utf16String> reply) {
        on_complete(reply.is_error() ? Utf16String {} : reply.release_value());
    }));
}

// The page names what it blocked, so its kind is taken only from those the content blocker names, and the list of what
// was blocked is kept short, each host and kind listed once.
static constexpr size_t MAX_BLOCKED_RESOURCES = 100;

// DNS allows no longer name, even with a trailing dot, so nothing loads from such a host.
static constexpr size_t MAX_BLOCKED_RESOURCE_HOST_LENGTH = 254;

static StringView known_blocked_resource_kind(StringView kind)
{
    static constexpr Array kinds { "Script"sv, "Image"sv, "Stylesheet"sv, "Font"sv, "Media"sv, "Frame"sv, "Request"sv };
    for (auto known_kind : kinds) {
        if (kind == known_kind)
            return known_kind;
    }
    return "Request"sv;
}

void ViewImplementation::did_block_resource(Badge<WebContentPage>, URL::URL const& url, StringView kind)
{
    if (m_blocked_resources.size() >= MAX_BLOCKED_RESOURCES)
        return;

    auto host = MUST(String::from_utf8(url.serialized_host()));
    auto resource_kind = known_blocked_resource_kind(kind);
    auto is_listed = any_of(m_blocked_resources, [&](auto const& resource) { return resource.host == host && resource.kind == resource_kind; });
    if (host.is_empty() || host.byte_count() > MAX_BLOCKED_RESOURCE_HOST_LENGTH || is_listed)
        return;

    m_blocked_resources.append({ move(host), MUST(String::from_utf8(resource_kind)) });
    notify_content_blocking_changed();
}

void ViewImplementation::reset_blocked_resources()
{
    m_blocked_resources.clear();
    notify_content_blocking_changed();
}

void ViewImplementation::notify_content_blocking_changed()
{
    if (on_content_blocking_change)
        on_content_blocking_change(content_blocking_snapshot());
}

ContentBlockingSnapshot ViewImplementation::content_blocking_snapshot() const
{
    ContentBlockingSnapshot snapshot;
    snapshot.blocked_resources = m_blocked_resources;

    if (m_crash_state.has_value() || !traversable().active_document().host())
        return snapshot;

    auto entry = traversable().active_session_history_entry();
    if (!entry)
        return snapshot;

    snapshot.site = Web::content_blocking_site(entry->url);
    if (!snapshot.site.has_value())
        return snapshot;

    if (!Application::the().content_blocking_enabled())
        snapshot.state = ContentBlockingState::Disabled;
    else if (!Application::settings().content_blocker_enabled_for_site(*snapshot.site))
        snapshot.state = ContentBlockingState::SiteDisabled;
    else
        snapshot.state = Application::the().has_content_blocking_rules() ? ContentBlockingState::Enabled : ContentBlockingState::NoRules;

    return snapshot;
}

void ViewImplementation::debug_request(ByteString const& request, ByteString const& argument)
{
    page().async_debug_request(request, argument);
}

void ViewImplementation::run_javascript(String const& js_source)
{
    page().async_run_javascript(js_source);
}

void ViewImplementation::js_console_input(String const& js_source, DevTools::DevToolsDelegate::OnScriptEvaluationComplete on_complete)
{
    page().async_js_console_input(js_source, m_page_requests.track(IPC::settling(move(on_complete))));
}

void ViewImplementation::evaluate_console_input(String const& source, DevTools::DevToolsDelegate::OnConsoleInputEvaluated on_complete)
{
    page().async_evaluate_console_input(source, m_page_requests.track(IPC::settling(move(on_complete))));
}

void ViewImplementation::exit_fullscreen()
{
    page().async_exit_fullscreen();
}

void ViewImplementation::request_pointer_lock(Badge<WebContentPage>, WebContentPage& page, Web::HTML::CrossProcessId document_id, bool has_transient_activation, IPC::Reply<Web::PointerLockResponse> reply)
{
    // NB: The lock of another document is not taken from it.
    if (m_pointer_lock_holder.has_value()) {
        reply(Web::PointerLockResponse::DeniedAsLockedByAnotherDocument);
        return;
    }
    if (!traversable().has_system_focus()) {
        reply(Web::PointerLockResponse::Denied);
        return;
    }

    // NB: The renderer takes a mouse event for the page's top-level traversable, or for a local root it names. A page
    //     hosting an isolated frame has no traversable of its own, so the locked pointer's events name the navigable
    //     whose container another page holds, under which the page hosts the document. Only the active document of a
    //     navigable locks the pointer.
    RefPtr<CanonicalDocument> document;
    Optional<Web::HTML::CrossProcessId> root_navigable_id;
    traversable().for_each_in_inclusive_subtree([&](CanonicalNavigable& navigable) {
        auto candidate = navigable.document_with_id(document_id);
        if (!candidate || candidate->host() != &page || candidate.ptr() != &navigable.active_document())
            return IterationDecision::Continue;
        document = move(candidate);
        for (auto* ancestor = &navigable; ancestor; ancestor = ancestor->parent()) {
            if (ancestor->has_remote_host() && &ancestor->remote_host() == &page) {
                root_navigable_id = ancestor->id();
                break;
            }
        }
        return IterationDecision::Break;
    });

    // https://w3c.github.io/pointerlock/#dom-element-requestpointerlock
    // NB: The view decides these steps, as it does not take the page's word for them.
    if (!document) {
        reply(Web::PointerLockResponse::Denied);
        return;
    }
    // 3. If the 'relevant global object does not have transient activation and the Document has not previously
    //    released a successful pointer lock with exitPointerLock():
    if (!document->has_released_pointer_lock() && !(has_transient_activation && page.has_transient_user_activation())) {
        reply(Web::PointerLockResponse::DeniedWithoutActivation);
        return;
    }
    // 4. If this's node document's active sandboxing flag set has the sandboxed pointer lock browsing context flag set:
    if (has_flag(document->active_sandboxing_flag_set(), Web::HTML::SandboxingFlagSet::SandboxedPointerLock)) {
        reply(Web::PointerLockResponse::DeniedAsSandboxed);
        return;
    }

    // NB: The page has the lock only once the UI has the pointer, so that every mouse event the page gets while it has
    //     the lock is one of the locked pointer. A view without a UI has no pointer to capture.
    auto host = document->origin().is_opaque() ? String {} : document->origin().host().serialize();
    m_pointer_lock_holder = PointerLockHolder { page, document.release_nonnull(), root_navigable_id, move(reply) };
    if (on_pointer_lock_change)
        on_pointer_lock_change(true, host);
    else
        did_capture_pointer();
}

void ViewImplementation::did_capture_pointer()
{
    if (!m_pointer_lock_holder.has_value() || !m_pointer_lock_holder->pending_reply.has_value())
        return;
    m_pointer_lock_holder->document->set_has_released_pointer_lock(false);
    m_pointer_lock_holder->pending_reply.release_value()(Web::PointerLockResponse::Granted);
}

// NB: A release from a page that does not hold the lock, as one whose lock the view took already, changes nothing.
void ViewImplementation::release_pointer_lock(Badge<WebContentPage>, WebContentPage& page, bool released_by_document)
{
    if (m_pointer_lock_holder.has_value() && m_pointer_lock_holder->page.ptr() == &page)
        end_pointer_lock(released_by_document ? PointerLockEnd::ReleasedByDocument : PointerLockEnd::Released);
}

void ViewImplementation::exit_pointer_lock()
{
    end_pointer_lock(PointerLockEnd::TakenByUser);
}

// NB: Every lock ends here, whoever ends it.
void ViewImplementation::end_pointer_lock(PointerLockEnd end)
{
    if (!m_pointer_lock_holder.has_value())
        return;
    auto holder = m_pointer_lock_holder.release_value();

    // NB: A lock that ends before the UI had the pointer is one the page never got.
    if (holder.pending_reply.has_value())
        (*holder.pending_reply)(Web::PointerLockResponse::Denied);
    else if (end == PointerLockEnd::TakenByUser)
        holder.page->async_take_pointer_lock();
    // NB: Only a document that ends its own lock locks the pointer again without the activation of the user's input.
    //     Otherwise a page could lock the pointer again each time the user lets go of it. A request that ends before the
    //     UI had the pointer changes nothing.
    if (!holder.pending_reply.has_value())
        holder.document->set_has_released_pointer_lock(end == PointerLockEnd::ReleasedByDocument);
    if (on_pointer_lock_change)
        on_pointer_lock_change(false, {});
}

// NB: Only the page whose fullscreen request is waiting acts on the refusal. The tab's other pages ignore it.
void ViewImplementation::deny_fullscreen_window()
{
    traversable().for_each_hosting_page([](WebContentPage& page) {
        page.async_deny_fullscreen_window();
    });
}

void ViewImplementation::set_is_fullscreen(Web::ViewportIsFullscreen is_fullscreen)
{
    if (m_is_fullscreen == is_fullscreen)
        return;
    m_is_fullscreen = is_fullscreen;

    // NB: handle_resize() carries the state to the page displaying the tab. A page holding only part of the tab has
    //     no viewport of its own to resize, and a fullscreen request its document made waits on the state.
    traversable().for_each_hosting_page([&](WebContentPage& page) {
        if (!page.displays_tab())
            page.async_set_viewport_is_fullscreen(is_fullscreen);
    });

    handle_resize();
}

void ViewImplementation::alert_closed()
{
    traversable().close_dialog(Web::PendingDialog::Alert);
}

void ViewImplementation::before_unload_closed(bool accepted)
{
    traversable().close_dialog(Web::PendingDialog::BeforeUnload, accepted);
}

void ViewImplementation::confirm_closed(bool accepted)
{
    traversable().close_dialog(Web::PendingDialog::Confirm, accepted);
}

void ViewImplementation::prompt_closed(Optional<Utf16String> const& response)
{
    traversable().close_dialog(Web::PendingDialog::Prompt, {}, response);
}

Optional<ViewImplementation::AuthenticationRequestId> ViewImplementation::request_authentication(URL::URL const& url, NavigatesTopLevelTraversable navigates_top_level_traversable, Function<void(AuthenticationResult)> on_complete)
{
    if (!on_request_authentication)
        return {};
    auto id = m_next_authentication_request_id++;
    m_authentication_requests.append({ id, url, navigates_top_level_traversable, move(on_complete) });
    show_the_next_authentication_request();
    return id;
}

void ViewImplementation::show_the_next_authentication_request()
{
    if (m_shown_authentication_request.has_value() || m_authentication_requests.is_empty() || !on_request_authentication)
        return;
    auto const& request = m_authentication_requests.first();
    m_shown_authentication_request = request.id;
    if (request.navigates_top_level_traversable == NavigatesTopLevelTraversable::Yes)
        cover_the_page_for_the_shown_authentication_request(request.url);
    on_request_authentication(request.id, request.url, request.navigates_top_level_traversable);
}

void ViewImplementation::cover_the_page_for_the_shown_authentication_request(URL::URL const& url)
{
    m_url_of_the_navigation_that_covers_the_page = url;
    update_displayed_url();

    if (auto hold = m_page_cover_hold.strong_ref()) {
        m_page_cover_hold_of_the_shown_authentication_request = move(hold);
        return;
    }
    auto hold = PageCoverHold::create([weak_this = make_weak_ptr()] {
        if (!weak_this)
            return;
        weak_this->m_url_of_the_navigation_that_covers_the_page.clear();
        weak_this->update_displayed_url();
        if (weak_this->on_page_cover_change)
            weak_this->on_page_cover_change(false);
    });
    m_page_cover_hold = hold;
    m_page_cover_hold_of_the_shown_authentication_request = move(hold);
    if (on_page_cover_change)
        on_page_cover_change(true);
}

void ViewImplementation::cancel_authentication_request(AuthenticationRequestId id)
{
    auto index = m_authentication_requests.find_first_index_if([&](auto const& request) { return request.id == id; });
    if (!index.has_value())
        return;
    m_authentication_requests.remove(*index);
    if (m_shown_authentication_request != id)
        return;

    m_shown_authentication_request.clear();
    // The page stays covered if the next request covers it as well.
    auto page_cover_hold = move(m_page_cover_hold_of_the_shown_authentication_request);
    if (on_cancel_authentication_request)
        on_cancel_authentication_request(id);
    show_the_next_authentication_request();
}

void ViewImplementation::authentication_closed(AuthenticationRequestId id, Optional<AuthenticationStore::Credentials> credentials)
{
    // The UI may close a request that was cancelled before it heard so.
    if (m_shown_authentication_request != id)
        return;
    m_shown_authentication_request.clear();
    // The steps of the request may keep the page covered.
    auto page_cover_hold = move(m_page_cover_hold_of_the_shown_authentication_request);
    auto request = m_authentication_requests.take_first();

    // The requests that wait hear of the credentials first, or the user would be asked once for each of them.
    Vector<AuthenticationRequest> waiting_requests;
    if (credentials.has_value())
        waiting_requests = exchange(m_authentication_requests, {});

    if (credentials.has_value())
        request.on_complete(credentials.release_value());
    else
        request.on_complete(Empty {});
    for (auto& waiting_request : waiting_requests)
        waiting_request.on_complete(CredentialsOfAnotherRequest {});

    show_the_next_authentication_request();
}

// The UI shows one dialog of a kind at a time, so a page asking while another page's is open is told it closed.
static bool another_page_awaits(RefPtr<WebContentPage> const& owner, WebContentPage& requesting_page)
{
    return owner && owner->is_open() && owner.ptr() != &requesting_page;
}

void ViewImplementation::did_request_color_picker(Badge<WebContentPage>, WebContentPage& requesting_page, u64 request_id, Color current_color)
{
    // That goes for the page that opened the picker, too: The UI would refuse it, and we'd forget whose picker is open.
    if ((m_color_picker_page && m_color_picker_page->is_open()) || !on_request_color_picker) {
        requesting_page.async_color_picker_update(request_id, {}, Web::HTML::ColorPickerUpdateState::Closed);
        return;
    }
    m_color_picker_page = requesting_page;
    m_color_picker_request_id = request_id;
    on_request_color_picker(++m_color_picker_id, current_color);
}

void ViewImplementation::did_withdraw_color_picker(Badge<WebContentPage>, WebContentPage& page)
{
    if (m_color_picker_page.ptr() == &page)
        withdraw_color_picker();
}

void ViewImplementation::withdraw_color_picker()
{
    m_color_picker_page.clear();
    if (on_withdraw_color_picker)
        on_withdraw_color_picker();
}

void ViewImplementation::color_picker_update(u64 picker_id, Optional<Color> picked_color, Web::HTML::ColorPickerUpdateState state)
{
    // The UI may answer for a picker that was withdrawn before it heard so.
    if (!m_color_picker_page || picker_id != m_color_picker_id)
        return;
    NonnullRefPtr<WebContentPage> target = *m_color_picker_page;
    if (state == Web::HTML::ColorPickerUpdateState::Closed)
        m_color_picker_page.clear();
    target->async_color_picker_update(m_color_picker_request_id, picked_color, state);
}

void ViewImplementation::did_request_date_picker(Badge<WebContentPage>, WebContentPage& requesting_page, Utf16String input_type, Utf16String value, Utf16String minimum, Utf16String maximum, IPC::Reply<Optional<Utf16String>> reply)
{
    if (another_page_awaits(m_date_picker_page, requesting_page) || !on_request_date_picker)
        return;
    reply.on_cancelled([this] { withdraw_date_picker(); });
    m_date_picker_page = requesting_page;
    m_date_picker_reply = move(reply);
    on_request_date_picker(input_type, value, minimum, maximum);
}

void ViewImplementation::date_picker_closed(Optional<Utf16String> picked_value)
{
    m_date_picker_page.clear();
    if (m_date_picker_reply.has_value())
        m_date_picker_reply.release_value()(picked_value);
}

void ViewImplementation::withdraw_date_picker()
{
    date_picker_closed({});
    if (on_withdraw_date_picker)
        on_withdraw_date_picker();
}

void ViewImplementation::did_request_file_picker(Badge<WebContentPage>, WebContentPage& requesting_page, Web::HTML::FileFilter const& accepted_file_types, Web::HTML::AllowMultipleFiles allow_multiple_files, IPC::Reply<Vector<Web::HTML::SelectedFile>> reply)
{
    if (another_page_awaits(m_file_picker_page, requesting_page) || !on_request_file_picker)
        return;
    reply.on_cancelled([this] { withdraw_file_picker(); });
    m_file_picker_page = requesting_page;
    m_file_picker_reply = move(reply);
    on_request_file_picker(accepted_file_types, allow_multiple_files);
}

void ViewImplementation::file_picker_closed(Vector<Web::HTML::SelectedFile> selected_files)
{
    m_file_picker_page.clear();
    if (m_file_picker_reply.has_value())
        m_file_picker_reply.release_value()(selected_files);
}

void ViewImplementation::withdraw_file_picker()
{
    file_picker_closed({});
    if (on_withdraw_file_picker)
        on_withdraw_file_picker();
}

void ViewImplementation::did_request_select_dropdown(Badge<WebContentPage>, WebContentPage& requesting_page, Gfx::IntRect select_rect, float item_font_size, Vector<Web::HTML::SelectItem> items, IPC::Reply<Optional<u32>> reply)
{
    // A headless view shows no menu, but the select is open all the same. Tests can choose an item in the page.
    // NB: In a terminal, someone uses the page. Without a menu, they can only choose with the keys of a closed select.
    auto headless_mode = Application::browser_options().headless_mode;
    if (!on_request_select_dropdown && (!headless_mode.has_value() || headless_mode == HeadlessMode::Terminal))
        return;
    if (another_page_awaits(m_select_dropdown_page, requesting_page))
        return;
    // NB: The view owns the reply, and the callback goes with it.
    reply.on_cancelled([this] { close_select_dropdown(); });
    m_select_dropdown_page = requesting_page;
    m_select_dropdown_reply = move(reply);
    if (on_request_select_dropdown)
        on_request_select_dropdown({ to_widget_position(select_rect.location()), select_rect.size() }, static_cast<float>(item_font_size / device_pixel_ratio()), move(items));
}

void ViewImplementation::did_update_select_dropdown(Badge<WebContentPage>, WebContentPage& requesting_page, Gfx::IntRect select_rect, float item_font_size, Vector<Web::HTML::SelectItem> items)
{
    // An update sent before the page heard that its picker closed has no menu to update.
    if (m_select_dropdown_page.ptr() == &requesting_page && on_update_select_dropdown)
        on_update_select_dropdown({ to_widget_position(select_rect.location()), select_rect.size() }, static_cast<float>(item_font_size / device_pixel_ratio()), move(items));
}

void ViewImplementation::close_select_dropdown()
{
    m_select_dropdown_reply.clear();
    m_select_dropdown_page.clear();
    if (on_close_select_dropdown)
        on_close_select_dropdown();
}

void ViewImplementation::select_dropdown_closed(Optional<u32> const& selected_item_id)
{
    if (!m_select_dropdown_reply.has_value())
        return;
    m_select_dropdown_page.clear();
    m_select_dropdown_reply.release_value()(selected_item_id);
}

// The page hosting the tab's focused navigable, which the view's own page is when no other process hosts it.
WebContentPage& ViewImplementation::focused_navigable_host() const
{
    auto host = traversable().focused_navigable_host();
    return host ? *host : page();
}

void ViewImplementation::copy_selection(Optional<Web::HTML::CrossProcessId> only_document)
{
    auto& host = focused_navigable_host();
    begin_clipboard_command(host);
    host.async_copy_selection(only_document);
}

void ViewImplementation::cut_selection(Optional<Web::HTML::CrossProcessId> only_document)
{
    auto& host = focused_navigable_host();
    begin_clipboard_command(host);
    host.async_cut_selection(only_document);
}

// NB: A page runs its commands in the order they were sent, and reports each one it ran, so the earliest command of a
//     page is the one it reports next. An expired command stays until then, for its report not to end a later one.
void ViewImplementation::begin_clipboard_command(WebContentPage& host)
{
    m_clipboard_commands_in_flight.remove_all_matching([](auto const& command) { return !command.host->is_open(); });
    m_clipboard_commands_in_flight.append({ host, MonotonicTime::now() });
}

// NB: The user asked for the command, so the page may write the clipboard until it has run it, however long it is busy
//     first, up to the bound on the delivery of input.
bool ViewImplementation::is_running_clipboard_command_on(WebContentPage const& page) const
{
    auto now = MonotonicTime::now();
    return any_of(m_clipboard_commands_in_flight, [&](auto const& command) {
        return command.host.ptr() == &page && now - command.sent_at < longest_user_activation_delivery;
    });
}

void ViewImplementation::did_run_clipboard_command(Badge<WebContentPage>, WebContentPage const& page)
{
    auto index = m_clipboard_commands_in_flight.find_first_index_if([&](auto const& command) { return command.host.ptr() == &page; });
    if (index.has_value())
        m_clipboard_commands_in_flight.remove(*index);
}

void ViewImplementation::paste_from_clipboard(Web::Clipboard::PasteMode paste_mode, Optional<Web::HTML::CrossProcessId> only_document)
{
    // The user asked the browser to paste, which hands the page the system clipboard data.
    read_clipboard_item([weak_this = make_weak_ptr(), host = NonnullRefPtr { focused_navigable_host() }, paste_mode, only_document](Web::Clipboard::SystemClipboardItem item) {
        if (!host->is_open())
            return;
        if (only_document.has_value() && (!weak_this || weak_this->id_of_focused_document() != only_document))
            return;
        Web::Clipboard::apply_paste_mode(item, paste_mode);
        Vector<Web::Clipboard::SystemClipboardItem> system_clipboard_data;
        if (!item.system_clipboard_representations.is_empty())
            system_clipboard_data.append(move(item));

        host->give_user_activation();
        host->async_paste_from_clipboard(move(system_clipboard_data), only_document);
    });
}

void ViewImplementation::set_marked_text_from_input_method(Utf16String const& text)
{
    auto& host = focused_navigable_host();
    host.async_set_marked_text_from_input_method(text);
}

void ViewImplementation::commit_text_from_input_method(Utf16String const& text, i32 replacement_start, i32 replacement_length)
{
    auto& host = focused_navigable_host();
    if (!text.is_empty())
        allow_text_replacement_request_for(text.utf16_view().code_unit_at(text.length_in_code_units() - 1));
    host.async_commit_text_from_input_method(text, replacement_start, replacement_length);
}

void ViewImplementation::allow_text_replacement_request_for(u32 typed_code_point)
{
    static constexpr Array<u32, 10> word_enders { ' ', '\t', '\n', 0xA0, '.', ',', ';', ':', '!', '?' };
    if (!any_of(word_enders, [&](u32 word_ender) { return word_ender == typed_code_point; }))
        return;
    // A few may be in flight at once, when the user types fast.
    static constexpr size_t maximum_allowed = 4;
    m_text_replacement_requests_allowed = min(m_text_replacement_requests_allowed + 1, maximum_allowed);
}

void ViewImplementation::unmark_text_from_input_method()
{
    auto& host = focused_navigable_host();
    host.async_unmark_text_from_input_method();
}

void ViewImplementation::set_input_method_state(Badge<WebContentPage>, InputMethodState state)
{
    m_input_method_state = move(state);

    if (on_input_method_state_change)
        on_input_method_state_change();
}

void ViewImplementation::read_clipboard_item(Function<void(Web::Clipboard::SystemClipboardItem)> on_read) const
{
    on_read(clipboard_item());
}

// NB: The tab remembers the last clipboard write by one of its pages, so a page reads back only what its origin wrote in
//     the same tab.
void ViewImplementation::did_insert_clipboard_item_written_by(URL::Origin writer, Web::Clipboard::SystemClipboardItem item)
{
    m_last_clipboard_write_by_a_page = ClipboardWrite { move(writer), move(item) };
}

// Whatever wrote to the clipboard since, a page learns nothing new from data that its origin wrote itself. So compare
// the clipboard's data with that origin's write, rather than tracking every change to the clipboard.
bool ViewImplementation::is_clipboard_data_written_by(Web::Clipboard::SystemClipboardItem const& item, URL::Origin const& origin) const
{
    if (!m_last_clipboard_write_by_a_page.has_value() || !m_last_clipboard_write_by_a_page->writer.is_same_origin(origin))
        return false;

    auto const& written_representations = m_last_clipboard_write_by_a_page->item.system_clipboard_representations;
    auto was_written = [&](Web::Clipboard::SystemClipboardRepresentation const& representation) {
        auto const* data = representation.data.get_pointer<ByteString>();
        return data && any_of(written_representations, [&](Web::Clipboard::SystemClipboardRepresentation const& written) {
            auto const* written_data = written.data.get_pointer<ByteString>();
            return written.name == representation.name && written_data && *written_data == *data;
        });
    };

    return !item.system_clipboard_representations.is_empty() && all_of(item.system_clipboard_representations, was_written);
}

Web::Clipboard::SystemClipboardItem ViewImplementation::clipboard_item() const
{
    return Application::the().clipboard_item();
}

void ViewImplementation::insert_clipboard_item(Web::Clipboard::SystemClipboardItem item)
{
    Application::the().insert_clipboard_item(move(item));
}

void ViewImplementation::toggle_page_mute_state()
{
    set_page_mute_state(Web::HTML::invert_mute_state(m_mute_state));
}

void ViewImplementation::set_page_mute_state(Web::HTML::MuteState mute_state, String const& extension_id)
{
    if (m_mute_state != mute_state)
        m_last_mute_extension_id = extension_id;
    m_mute_state = mute_state;
    apply_page_mute_state();
}

void ViewImplementation::apply_page_mute_state()
{
    traversable().for_each_hosting_page([&](WebContentPage& page) {
        page.client().set_audio_playback_mute_state(page.id(), m_mute_state);
    });
    ExtensionTabs::view_did_change(*this);
}

void ViewImplementation::update_audibility()
{
    auto audible = false;
    traversable().for_each_hosting_page([&](WebContentPage& page) {
        if (page.audibility() == Audio::Audibility::Audible)
            audible = true;
    });
    auto now = MonotonicTime::now();
    if (!audible && is_playing_audio())
        m_stopped_playing_audio_time = now;
    m_tab_indicators.set_active(TabIndicator::PlayingAudio, audible, now);
    did_change_activity();
    ExtensionTabs::view_did_change(*this);
}

void ViewImplementation::update_capture(CaptureDevice device)
{
    // An owned view has no tab of its own, so its capture shows on its owner's, with one linger for them all.
    if (m_owner_view_id.has_value()) {
        if (auto owner = find_view_by_id(*m_owner_view_id); owner.has_value())
            owner->update_capture(device);
        return;
    }

    auto capturing = false;
    auto check_pages_of = [&](ViewImplementation const& view) {
        view.traversable().for_each_hosting_page([&](WebContentPage& page) {
            if (page.is_capturing(device))
                capturing = true;
        });
    };

    check_pages_of(*this);
    for_each_view([&](ViewImplementation& view) {
        if (view.m_owner_view_id == m_view_id && view.has_traversable())
            check_pages_of(view);
        return IterationDecision::Continue;
    });
    m_tab_indicators.set_active(tab_indicator_of(device), capturing, MonotonicTime::now());
    did_change_activity();
    ExtensionTabs::view_did_change(*this);
}

void ViewImplementation::update_display_sharing(Badge<DisplayCaptureManager>)
{
    auto sources = DisplayCaptureManager::the().sources_shared_by(view_id());
    auto sharing = !sources.is_empty();
    // NB: The UI hears of what the tab shares before it shows the indicator.
    if (sharing)
        m_shared_display_sources = move(sources);
    m_tab_indicators.set_active(TabIndicator::SharingDisplay, sharing, MonotonicTime::now());
    did_change_activity();
    did_change_state();
    ExtensionTabs::view_did_change(*this);
}

void ViewImplementation::stop_sharing_display()
{
    if (auto tab_view = this->tab_view(); tab_view.has_value())
        DisplayCaptureManager::the().stop_sharing(tab_view->view_id());
}

void ViewImplementation::request_display_capture_choice(u64 choice_id, ScreenCapture::SelectionOptions options, URL::Origin const& origin_of_asking_document)
{
    // Tests have no user to ask: The picker answers as the test set up, and one that a test holds open stays open.
    if (Application::web_content_options().is_test_mode == IsTestMode::Yes) {
        auto choose = [&](ScreenCapture::SurfaceKind kind, String label) {
            answer_display_capture_choice(choice_id, DisplayCaptureChoice { .kind = kind, .native_handle = 0, .label = move(label) });
        };
        auto answer = m_next_display_capture_choice_for_testing.value_or(ScreenCapture::BrowserPickerAnswerForTesting::Cancel);
        m_next_display_capture_choice_for_testing.clear();
        switch (answer) {
        case ScreenCapture::BrowserPickerAnswerForTesting::Monitor:
            choose(ScreenCapture::SurfaceKind::Monitor, "Chosen monitor"_string);
            break;
        case ScreenCapture::BrowserPickerAnswerForTesting::Window:
            choose(ScreenCapture::SurfaceKind::Window, "Chosen window"_string);
            break;
        case ScreenCapture::BrowserPickerAnswerForTesting::Cancel:
            answer_display_capture_choice(choice_id, {});
            break;
        case ScreenCapture::BrowserPickerAnswerForTesting::StaysOpen:
            m_open_display_capture_choice_for_testing = choice_id;
            break;
        }
        return;
    }

    if (!on_request_display_capture_choice) {
        answer_display_capture_choice(choice_id, {});
        return;
    }
    on_request_display_capture_choice(choice_id, options, origin_of_asking_document);
}

void ViewImplementation::answer_display_capture_choice(u64 choice_id, Optional<DisplayCaptureChoice> const& choice)
{
    DisplayCaptureManager::the().display_capture_choice_answered(view_id(), choice_id, choice);
}

void ViewImplementation::withdraw_display_capture_choice(u64 choice_id)
{
    if (m_open_display_capture_choice_for_testing == choice_id)
        m_open_display_capture_choice_for_testing.clear();
    if (on_withdraw_display_capture_choice)
        on_withdraw_display_capture_choice(choice_id);
}

void ViewImplementation::reset_display_capture_choice_for_testing()
{
    m_next_display_capture_choice_for_testing.clear();
    m_open_display_capture_choice_for_testing.clear();
}

void ViewImplementation::did_release_page(Badge<CanonicalTraversable>)
{
    update_audibility();
    for (auto device : CAPTURE_DEVICES)
        update_capture(device);
}

void ViewImplementation::reset_page_media_state()
{
    update_audibility();
    for (auto device : CAPTURE_DEVICES)
        update_capture(device);

    if (m_screen_wake_lock_state != Web::ScreenWakeLockState::Released) {
        m_screen_wake_lock_state = Web::ScreenWakeLockState::Released;
        if (on_screen_wake_lock_state_changed)
            on_screen_wake_lock_state_changed(m_screen_wake_lock_state);
    }
}

void ViewImplementation::did_change_screen_wake_lock_state(Badge<WebContentPage>, Web::ScreenWakeLockState wake_lock_state)
{
    if (m_screen_wake_lock_state == wake_lock_state)
        return;

    m_screen_wake_lock_state = wake_lock_state;
    if (on_screen_wake_lock_state_changed)
        on_screen_wake_lock_state_changed(m_screen_wake_lock_state);
}

bool ViewImplementation::had_user_edits() const
{
    // Each page of the tab reports for the documents it hosts.
    bool had_user_edits = false;
    traversable().for_each_hosting_page([&](WebContentPage& page) {
        if (page.had_user_edits())
            had_user_edits = true;
    });
    return had_user_edits;
}

bool ViewImplementation::needs_beforeunload_check() const
{
    // Each page of the tab reports for the documents it hosts.
    bool needs_beforeunload_check = false;
    traversable().for_each_hosting_page([&](WebContentPage& page) {
        if (page.needs_beforeunload_check())
            needs_beforeunload_check = true;
    });
    return needs_beforeunload_check;
}

void ViewImplementation::did_change_background_color(Badge<WebContentPage>, Gfx::Color color)
{
    set_page_background_color(color);
}

void ViewImplementation::set_page_background_color_to_system_canvas(bool dark)
{
    auto color_scheme = dark ? Web::CSS::PreferredColorScheme::Dark : Web::CSS::PreferredColorScheme::Light;
    m_system_canvas_background_color = Web::CSS::SystemColor::canvas(color_scheme);
    set_page_background_color(preferred_canvas_background_color());
}

void ViewImplementation::set_page_background_color(Gfx::Color color)
{
    m_page_background_color = color;
    if (on_page_background_color_change)
        on_page_background_color_change(m_page_background_color);
}

Gfx::Color ViewImplementation::preferred_canvas_background_color() const
{
    auto color_scheme = Application::the().website_color_scheme();
    if (color_scheme != Web::CSS::PreferredColorScheme::Auto)
        return Web::CSS::SystemColor::canvas(color_scheme);
    return m_system_canvas_background_color;
}

void ViewImplementation::did_allocate_backing_stores(Badge<WebContentPage>, Vector<i32> bitmap_ids, Vector<Gfx::SharedImage> backing_stores)
{
    install_backing_stores(move(bitmap_ids), move(backing_stores));
}

void ViewImplementation::did_add_backing_stores(Badge<WebContentPage>, Vector<i32> bitmap_ids, Vector<Gfx::SharedImage> backing_stores)
{
    // The compositor's presentations from backing stores that were refused are handed straight back.
    if (auto result = m_backing_stores->add(move(bitmap_ids), move(backing_stores)); result.is_error())
        warnln("Could not add backing stores for page {}: {}", page().id(), result.error());
}

void ViewImplementation::did_retire_backing_stores(Badge<WebContentPage>, ReadonlySpan<i32> bitmap_ids)
{
    m_backing_stores->retire(bitmap_ids);
}

void ViewImplementation::install_backing_stores(Vector<i32> bitmap_ids, Vector<Gfx::SharedImage> backing_stores)
{
    dbgln_if(COMPOSITOR_DEBUG, "[Compositor] UI installing {} backing stores for page {} had_usable_bitmap={}",
        backing_stores.size(), page().id(), m_backing_stores->has_usable_front_bitmap());
    // A publication that can't be imported is refused, and its front backing store goes straight back, since nothing
    // here will ever present from it.
    auto front_bitmap_id = bitmap_ids.first();
    if (auto result = m_backing_stores->install(move(bitmap_ids), move(backing_stores)); result.is_error()) {
        warnln("Could not install backing stores for page {}: {}", page().id(), result.error());
        page().release_presented_bitmap(front_bitmap_id);
    }
}

void ViewImplementation::update_zoom()
{
    // Every process showing part of the tab lays out and converts input at the tab's zoom level.
    traversable().for_each_hosting_page([&](WebContentPage& page) {
        page.async_set_zoom_level(m_zoom_level);
    });
    ExtensionTabs::view_did_change(*this);
}

void ViewImplementation::apply_zoom_for_current_host()
{
    // A popup can fill its entire size limit in CSS pixels. Applying the browser's page zoom would put part of it
    // outside the viewport, even at the end of its own scroll range.
    if (is_extension_popup() || m_zoom_is_per_tab)
        return;

    auto zoom_level = Application::settings().zoom_for_host(current_host_for_settings(), m_is_private);
    m_zoom_level_of_host = zoom_level;
    if (zoom_level == m_zoom_level)
        return;

    m_zoom_level = zoom_level;
    update_zoom();
}

// The device pixel ratio a test set in `page`, which displays the tab: the pages that show the tab later lay out at it
// too, and `page` takes it after any viewport sent to it before.
void ViewImplementation::set_device_pixel_ratio_for_testing(WebContentPage& page, double device_pixel_ratio)
{
    m_device_pixel_ratio = device_pixel_ratio;
    send_viewport_to_page(page);
}

Gfx::IntRect ViewImplementation::rect_fitting_frame(Gfx::IntSize frame_size, Gfx::IntSize target_size)
{
    return Compositing::rect_fitting_frame(frame_size, target_size);
}

void ViewImplementation::send_viewport_to_page(WebContentPage& page)
{
    // The UI can send the same viewport again. Only a change to the size or scale
    // invalidates a capture, even if a later resize restores the original values.
    auto size = viewport_size();
    if (size != m_last_sent_viewport_size || m_device_pixel_ratio != m_last_sent_device_pixel_ratio) {
        ++m_viewport_generation;
        m_last_sent_viewport_size = size;
        m_last_sent_device_pixel_ratio = m_device_pixel_ratio;
    }
    page.async_set_viewport(size, m_device_pixel_ratio, m_is_fullscreen);
}

void ViewImplementation::handle_resize()
{
    send_viewport_to_page(page());
    if (m_page_host)
        m_page_host->fit_of_view_changed({}, *this);

    // The page forwards its new size to the compositor once it has laid it out. Until then, scaling frames to fit needs
    // the compositor to keep presenting them whole at the size they were laid out for.
    if (!m_scales_frames_to_fit)
        Application::the().update_compositor_viewport(page().compositor_context_id(), viewport_size().to_type<int>(), m_device_pixel_ratio, Compositing::WindowResizingInProgress::Yes);

    if (m_debugger_paused) {
        m_debugger_overlay_pointer_state.reset();
        update_ui_overlays();
        apply_cursor();
        apply_tooltip();
    }
}

ErrorOr<void> ViewImplementation::initialize_tab(Web::HTML::VisibilityState system_visibility_state, Optional<CanonicalTraversable&> traversable)
{
    if (!traversable.has_value()) {
        auto page = TRY(Application::the().open_page_for_new_tab(m_is_private));
        traversable = page->traversable();
    }
    display_traversable(*traversable, system_visibility_state);
    // The launched process's initial page, or the page the opener's process opened for the tab, displays it.
    VERIFY(page().is_open());
    VERIFY(page().client().is_private() == m_is_private);

    if (m_window_handle.is_empty()) {
        m_window_handle = generate_random_uuid();
        ExtensionTabs::view_did_open(*this);
        if (is_exposed_to_webdriver()) {
            Application::the().notify_webdriver_window_created(m_window_handle);

            // NB: WebDriver BiDi names a top-level traversable by its window handle, so the traversable is reported as
            //     created once it has one.
            if (auto* webdriver_bidi = WebDriverBiDi::the())
                webdriver_bidi->top_level_traversable_did_get_window_handle(*traversable);
        }
    }
    prepare_page_for_tab(page());
    display_page_changed({});

    languages_changed();
    content_settings_changed();
    geolocation_settings_changed();

    using GeolocationErrorCode = Web::Geolocation::GeolocationPositionErrorCode;

    auto geolocation_error_code = [](Core::GeolocationError const& error) {
        switch (error.type) {
        case Core::GeolocationError::Type::PermissionDenied:
            return GeolocationErrorCode::PermissionDenied;
        case Core::GeolocationError::Type::Timeout:
            return GeolocationErrorCode::Timeout;
        case Core::GeolocationError::Type::PositionUnavailable:
            return GeolocationErrorCode::PositionUnavailable;
        }
        VERIFY_NOT_REACHED();
    };

    auto geolocation_result_handler = [this](WebContentPage& page, u64 id, Web::HTML::CrossProcessId document_id, bool is_watch) {
        return [weak_this = make_weak_ptr(), key = GeolocationRequestKey { page, id }, document_id, is_watch](GeolocationPositionData position, Optional<u16> error) {
            auto* view = weak_this.ptr();
            if (!view || !key.page->is_open())
                return;
            ScopeGuard update_location_in_use = [view] { view->update_location_in_use(); };

            // The user can revoke permission while the provider finds the position.
            if (!error.has_value() && (!Application::the().sites_can_ask_for_location() || !key.page->document_may_use(document_id, Web::Permissions::PermissionName::Geolocation))) {
                position = {};
                error = to_underlying(GeolocationErrorCode::PermissionDenied);
            }
            if (!is_watch) {
                if (auto request = view->m_geolocation_requests.take(key); request.has_value()) {
                    view->m_geolocation_request_documents.remove(key);
                    request->reply(position, error);
                }
                return;
            }

            if (!view->m_geolocation_watch_ids.contains(key))
                return;
            if (error == to_underlying(GeolocationErrorCode::PermissionDenied)) {
                if (auto watch = view->m_geolocation_watch_ids.take(key); watch.has_value())
                    Application::the().stop_watching_geolocation_position(*watch);
                view->m_geolocation_request_documents.remove(key);
            }
            key.page->async_geolocation_position_response(key.request_id, position, error);
        };
    };

    on_request_geolocation_position = [this, geolocation_error_code, geolocation_result_handler](WebContentPage& requesting_page, u64 request_id, Web::HTML::CrossProcessId document_id, IPC::Reply<WebView::GeolocationPositionData, Optional<u16>> reply) {
        ScopeGuard update_location_in_use = [this] { this->update_location_in_use(); };
        if (!Application::the().sites_can_ask_for_location()) {
            reply({}, to_underlying(GeolocationErrorCode::PermissionDenied));
            return;
        }

        if (auto previous_provider_request_id = m_geolocation_requests.take({ requesting_page, request_id }); previous_provider_request_id.has_value())
            Application::the().cancel_geolocation_position_request(previous_provider_request_id->provider_id);

        auto deliver = geolocation_result_handler(requesting_page, request_id, document_id, false);
        auto provider_request_id = Application::the().request_geolocation_position(
            [deliver](Core::GeolocationCoordinates coords) {
                deliver({ coords.latitude, coords.longitude, coords.accuracy, coords.altitude, coords.altitude_accuracy, coords.heading, coords.speed }, {});
            },
            [deliver, geolocation_error_code](Core::GeolocationError error) { deliver({}, to_underlying(geolocation_error_code(error))); });
        if (provider_request_id.is_error()) {
            reply({}, to_underlying(geolocation_error_code(provider_request_id.error())));
            return;
        }

        GeolocationRequestKey key { requesting_page, request_id };
        reply.on_cancelled([weak_this = make_weak_ptr(), key] {
            auto* view = weak_this.ptr();
            if (!view)
                return;
            auto request = view->m_geolocation_requests.take(key);
            if (!request.has_value())
                return;
            Application::the().cancel_geolocation_position_request(request->provider_id);
            view->m_geolocation_request_documents.remove(key);
            view->update_location_in_use();
        });
        m_geolocation_requests.set(key, { provider_request_id.release_value(), move(reply) });
        m_geolocation_request_documents.set(key, document_id);
    };

    on_start_geolocation_position_watch = [this, geolocation_error_code, geolocation_result_handler](WebContentPage& requesting_page, u64 request_id, Web::HTML::CrossProcessId document_id) {
        ScopeGuard update_location_in_use = [this] { this->update_location_in_use(); };
        if (!Application::the().sites_can_ask_for_location()) {
            requesting_page.async_geolocation_position_response(request_id, {}, to_underlying(GeolocationErrorCode::PermissionDenied));
            return;
        }

        if (auto previous_provider_watch_id = m_geolocation_watch_ids.take({ requesting_page, request_id }); previous_provider_watch_id.has_value())
            Application::the().stop_watching_geolocation_position(*previous_provider_watch_id);

        auto deliver = geolocation_result_handler(requesting_page, request_id, document_id, true);
        auto provider_watch_id = Application::the().start_watching_geolocation_position(
            [deliver](Core::GeolocationCoordinates coords) {
                deliver({ coords.latitude, coords.longitude, coords.accuracy, coords.altitude, coords.altitude_accuracy, coords.heading, coords.speed }, {});
            },
            [deliver, geolocation_error_code](Core::GeolocationError error) { deliver({}, to_underlying(geolocation_error_code(error))); });

        if (provider_watch_id.is_error()) {
            requesting_page.async_geolocation_position_response(request_id, {}, to_underlying(geolocation_error_code(provider_watch_id.error())));
            return;
        }

        m_geolocation_watch_ids.set({ requesting_page, request_id }, provider_watch_id.release_value());
        m_geolocation_request_documents.set({ requesting_page, request_id }, document_id);
    };

    on_stop_geolocation_position_watch = [this](WebContentPage& requesting_page, u64 request_id) {
        ScopeGuard update_location_in_use = [this] { this->update_location_in_use(); };
        auto provider_watch_id = m_geolocation_watch_ids.take({ requesting_page, request_id });
        if (!provider_watch_id.has_value())
            return;

        Application::the().stop_watching_geolocation_position(*provider_watch_id);
        m_geolocation_request_documents.remove({ requesting_page, request_id });
    };

    return {};
}

void ViewImplementation::cancel_all_native_geolocation_requests()
{
    auto geolocation_requests = move(m_geolocation_requests);
    for (auto const& request : geolocation_requests)
        Application::the().cancel_geolocation_position_request(request.value.provider_id);

    auto geolocation_watch_ids = move(m_geolocation_watch_ids);
    for (auto const& watch : geolocation_watch_ids)
        Application::the().stop_watching_geolocation_position(watch.value);
    m_geolocation_request_documents.clear();
    update_location_in_use();
}

void ViewImplementation::did_start_navigation()
{
    reset_blocked_resources();
    set_loading_state(true);
    dump_session_history("did-start-navigation"sv);
}

void ViewImplementation::did_cancel_loading(Badge<CanonicalNavigable>, bool canceled_navigation)
{
    set_loading_state(false);
    if (canceled_navigation)
        did_end_uncommitted_navigation("did-cancel-navigation"sv);
    else if (m_webdriver_navigation_observation.has_value())
        complete_webdriver_navigation();

    notify_load_finish();
}

void ViewImplementation::notify_load_finish()
{
    auto const& client_url = url();
    if (on_load_finish)
        on_load_finish(client_url);

    for (auto const& [id, listener] : m_navigation_listeners) {
        if (listener.on_load_finish)
            listener.on_load_finish(client_url);
    }
}

void ViewImplementation::did_finish_navigation()
{
    set_loading_state(false);
    m_page_translation->did_finish_loading();

    if (!m_webdriver_navigation_observation.has_value())
        return;

    switch (m_webdriver_navigation_observation->completion_source) {
    case WebDriverNavigationCompletionSource::CrashRecovery:
        m_webdriver_navigation_observation->load_completed = true;
        if (m_webdriver_navigation_observation->history_operation_completed)
            complete_webdriver_navigation();
        break;
    case WebDriverNavigationCompletionSource::Load:
        complete_webdriver_navigation();
        break;
    case WebDriverNavigationCompletionSource::HistoryTraversal:
        break;
    }
}

void ViewImplementation::set_loading_state(bool is_loading)
{
    if (!is_loading)
        m_is_leaving_paused_page = false;
    if (m_is_loading == is_loading)
        return;
    m_is_loading = is_loading;
    if (is_loading) {
        // Don't unload a page that took the place of the one the extension asked about.
        end_extension_discard();
        m_finished_loading_time.clear();
    } else {
        m_finished_loading_time = MonotonicTime::now();
    }
    did_change_activity();
    if (on_loading_state_change)
        on_loading_state_change(is_loading);
    ExtensionTabs::view_did_change(*this);
}

void ViewImplementation::run_webdriver_content_command(u64 command_id, Web::WebDriver::SessionBrowsingContext browsing_context, String const& name, JsonValue payload, Vector<String> arguments)
{
    // Discarding the document leaves the top-level traversable open. The browser can answer
    // these commands without waking the tab or consulting its closed page.
    if (m_document_discarded || has_lost_stand_in_page()) {
        if (name == "ensure_top_level_browsing_context_is_open"sv)
            return Application::the().complete_webdriver_content_command(command_id, JsonValue {});
        if (name == "get_current_url"sv)
            return Application::the().complete_webdriver_content_command(command_id, JsonValue { url().serialize() });
        if (name == "get_title"sv)
            return Application::the().complete_webdriver_content_command(command_id, JsonValue { m_has_document_title ? m_title.to_utf8() : String {} });
        if (name == "close_window"sv && !page().is_open()) {
            return close_discarded_tab_for_webdriver([command_id](auto response) {
                Application::the().complete_webdriver_content_command(command_id, move(response));
            });
        }
    }

    Optional<Web::HTML::CrossProcessId> navigable_id;
    if (browsing_context == Web::WebDriver::SessionBrowsingContext::Current)
        navigable_id = m_webdriver_current_navigable_id;

    run_webdriver_content_command(command_id, navigable_id, name, move(payload), move(arguments));
}

void ViewImplementation::run_webdriver_bidi_content_command(u64 command_id, Web::HTML::CrossProcessId navigable_id, String const& method, JsonValue params)
{
    run_webdriver_content_command(command_id, navigable_id, method, move(params), {}, WebDriverProtocol::BiDi);
}

void ViewImplementation::run_webdriver_content_command(u64 command_id, Optional<Web::HTML::CrossProcessId> navigable_id, String const& name, JsonValue payload, Vector<String> arguments, WebDriverProtocol protocol)
{
    if (Web::WebDriver::is_input_state_command(name)) {
        m_webdriver_input_commands.append({ command_id, { navigable_id, name, move(payload), move(arguments), protocol } });
        if (m_webdriver_input_commands.size() == 1)
            dispatch_next_webdriver_input_command();
        return;
    }
    dispatch_webdriver_content_command(command_id, navigable_id, name, move(payload), move(arguments), protocol);
}

void ViewImplementation::discard_webdriver_input_commands(bool process_crashed)
{
    auto queued = move(m_webdriver_input_commands);
    m_webdriver_input_command_running = false;
    m_webdriver_input_state = JsonValue {};
    for (auto const& command : queued) {
        if (auto running = find_value(m_running_webdriver_commands, [&](auto const& running) { return running.id == command.command_id; }); running.has_value())
            running->node.remove();
        m_webdriver_commands_waiting_for_a_document.remove(command.command_id);
        Application::the().complete_webdriver_content_command(command.command_id, Web::WebDriver::Error::from_code(process_crashed ? Web::WebDriver::ErrorCode::UnknownError : error_code_for_a_navigable_that_is_gone(command.command.protocol), process_crashed ? "WebContent crashed while waiting for input"sv : "Browsing context was discarded while waiting for input"sv));
    }
}

void ViewImplementation::dispatch_next_webdriver_input_command()
{
    if (m_webdriver_input_commands.is_empty() || m_webdriver_input_command_running)
        return;
    m_webdriver_input_command_running = true;
    m_webdriver_input_state_was_lost = false;
    auto const& queued = m_webdriver_input_commands.first();
    auto const& command = queued.command;
    JsonObject envelope;
    envelope.set("__webdriver_input_state"sv, m_webdriver_input_state);
    envelope.set("__webdriver_input_payload"sv, command.payload);
    dispatch_webdriver_content_command(queued.command_id, command.navigable_id, command.name, move(envelope), command.arguments, command.protocol);
}

void ViewImplementation::complete_webdriver_input_command(u64 command_id, Web::WebDriver::Response response)
{
    if (!m_webdriver_input_commands.is_empty() && m_webdriver_input_commands.first().command_id == command_id) {
        if (!response.is_error()) {
            // NB: A click's navigation wait can finish in the browser or a replacement page without an envelope.
            bool is_navigation_completion = m_webdriver_input_commands.first().command.name == "element_click"sv && response.value().is_null();
            if (!is_navigation_completion) {
                JsonValue discarded_state;
                auto& input_state = m_webdriver_input_state_was_lost ? discarded_state : m_webdriver_input_state;
                response = Web::WebDriver::unwrap_input_command_response(response.value(), input_state);
            }
        }
        if (m_webdriver_input_state_was_lost)
            response = Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::UnknownError, "Input state was lost while executing the command"sv);
        m_webdriver_input_commands.take_first();
        m_webdriver_input_command_running = false;
        // The content executor may complete before removing its local action-queue token.
        Core::deferred_invoke([weak_this = make_weak_ptr()] {
            if (weak_this)
                weak_this->dispatch_next_webdriver_input_command();
        });
    }
    Application::the().complete_webdriver_content_command(command_id, move(response));
}

static bool is_webdriver_cookie_command(StringView name)
{
    return name.is_one_of("get_all_cookies"sv, "get_named_cookie"sv, "add_cookie"sv, "delete_cookie"sv, "delete_all_cookies"sv);
}

// https://w3c.github.io/webdriver/#dfn-element-send-keys
// NB: The renderer splits the text on newlines into the paths of the files to select, if the element is a file input.
static Vector<ByteString> files_named_by_element_send_keys(StringView name, JsonValue const& envelope)
{
    if (name != "element_send_keys"sv || !envelope.is_object())
        return {};
    auto payload = envelope.as_object().get_object("__webdriver_input_payload"sv);
    if (!payload.has_value())
        return {};
    auto text = payload->get_string("text"sv);
    if (!text.has_value())
        return {};

    Vector<ByteString> files;
    text->bytes_as_string_view().for_each_split_view('\n', SplitBehavior::KeepEmpty, [&](StringView path) {
        files.append(path);
    });
    return files;
}

void ViewImplementation::dispatch_webdriver_content_command(u64 command_id, Optional<Web::HTML::CrossProcessId> navigable_id, String const& name, JsonValue payload, Vector<String> arguments, WebDriverProtocol protocol)
{
    if (m_crash_state.has_value() && !m_crash_state->recovery_started) {
        complete_webdriver_input_command(command_id, Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::UnknownError, "WebContent has crashed"sv));
        return;
    }

    // NB: A command runs in the process hosting the browsing context it runs against.
    RefPtr<WebContentPage> target = this->page();
    Optional<CanonicalNavigable&> navigable = traversable();
    if (navigable_id.has_value()) {
        // https://w3c.github.io/webdriver/#dfn-no-longer-open
        // A browsing context is said to be no longer open if its navigable has been destroyed.
        navigable = traversable().find(*navigable_id);
        if (!navigable.has_value()) {
            complete_webdriver_input_command(command_id, Web::WebDriver::Error::from_code(error_code_for_a_navigable_that_is_gone(protocol), "Window not found"sv));
            return;
        }
        target = traversable().page_hosting(*navigable);
    }

    // No page holds the navigable's document between the displayed document's unload and the activation of the
    // document another page populated to replace it, so the command waits for that document.
    if (navigable->is_being_handed_over()) {
        m_webdriver_commands_waiting_for_a_document.set(command_id, { navigable_id, name, move(payload), move(arguments), protocol });
        return;
    }

    if (!target || !target->is_open()) {
        complete_webdriver_input_command(command_id, Web::WebDriver::Error::from_code(error_code_for_a_navigable_that_is_gone(protocol), "Window not found"sv));
        return;
    }

    Optional<Compositing::ScreenshotRequestId> screenshot_request_id;
    if (Web::WebDriver::is_screenshot_command(name))
        screenshot_request_id = Application::the().begin_webdriver_screenshot_command(command_id, name, *target);

    if (protocol == WebDriverProtocol::Classic && name == "crash_current_page"sv) {
        // WebContent acknowledges the command before its deferred exit. The command ends when recovery starts.
        m_webdriver_commands_awaiting_crash.append(command_id);
        target->async_run_webdriver_command(command_id, navigable_id, name, move(payload), move(arguments), screenshot_request_id, m_page_requests.track([this, command_id](IPC::ReplyOr<Web::WebDriver::Response> reply) {
            if (reply.is_error() && reply.error() != IPC::ReplyError::Abandoned)
                return;
            if (!reply.is_error() && !reply.value().is_error())
                return;
            m_webdriver_commands_awaiting_crash.remove_first_matching([&](auto id) { return id == command_id; });
            if (reply.is_error())
                complete_webdriver_input_command(command_id, Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::UnknownError, "WebContent abandoned the command"sv));
            else
                complete_webdriver_input_command(command_id, reply.release_value());
        }));
        return;
    }

    auto command = make<RunningWebDriverCommand>(command_id, *target, name, navigable_id, protocol);
    if (protocol == WebDriverProtocol::Classic) {
        // A cookie command is for the active document when the command starts.
        if (is_webdriver_cookie_command(name))
            command->cookie_document_url = navigable->active_document_url();
        command->files_to_select = files_named_by_element_send_keys(name, payload);
    }
    send_webdriver_content_command(move(command), move(payload), move(arguments), screenshot_request_id);
}

void ViewImplementation::send_webdriver_content_command(NonnullOwnPtr<RunningWebDriverCommand> command, JsonValue payload, Vector<String> arguments, Optional<Compositing::ScreenshotRequestId> screenshot_request_id)
{
    auto& running = *command;
    m_running_webdriver_commands.append(running);
    auto on_complete = m_page_requests.track([this, command = move(command)](IPC::ReplyOr<Web::WebDriver::Response> reply) {
        // A navigation may already have handed this command to another page.
        if (!command->node.is_in_list())
            return;
        command->node.remove();
        if (!reply.is_error()) {
            complete_webdriver_input_command(command->id, reply.release_value());
            return;
        }
        if (!all_views().contains(m_view_id)) {
            complete_webdriver_input_command(command->id, Web::WebDriver::Error::from_code(error_code_for_a_navigable_that_is_gone(command->protocol), "Window closed while executing the command"sv));
            return;
        }
        if (reply.error() == IPC::ReplyError::Cancelled && complete_webdriver_content_command_after_navigation(*command))
            return;
        complete_webdriver_input_command(command->id, Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::UnknownError, reply.error() == IPC::ReplyError::PeerDisconnected ? "WebContent crashed while executing the command"sv : "WebContent was replaced while executing the command"sv));
    });
    if (running.protocol == WebDriverProtocol::BiDi)
        running.page->async_run_webdriver_bidi_command(running.id, *running.navigable_id, running.name, move(payload), screenshot_request_id, move(on_complete));
    else
        running.page->async_run_webdriver_command(running.id, running.navigable_id, running.only_waits_for_navigation ? "wait_for_navigation"_string : running.name, move(payload), move(arguments), screenshot_request_id, move(on_complete));
}

void ViewImplementation::run_webdriver_commands_waiting_for_a_document(Badge<CanonicalTraversable>)
{
    auto commands = move(m_webdriver_commands_waiting_for_a_document);
    for (auto& [command_id, command] : commands)
        dispatch_webdriver_content_command(command_id, command.navigable_id, command.name, move(command.payload), move(command.arguments), command.protocol);
}

bool ViewImplementation::is_running_webdriver_command_to_select_file(WebContentPage const& page, u64 command_id, StringView path) const
{
    return any_of(m_running_webdriver_commands, [&](auto const& command) {
        return command.id == command_id && command.page.ptr() == &page && command.files_to_select.contains_slow(path);
    });
}

// NB: An input command dispatches its input in the page it runs in, until any navigation it started takes that page
//     away.
bool ViewImplementation::is_running_webdriver_input_command_in(WebContentPage const& page) const
{
    if (!m_webdriver_input_command_running || m_webdriver_input_commands.is_empty())
        return false;
    return any_of(m_running_webdriver_commands, [&](auto const& command) {
        return command.id == m_webdriver_input_commands.first().command_id && command.page.ptr() == &page && !command.only_waits_for_navigation;
    });
}

Optional<URL::URL> ViewImplementation::url_of_webdriver_cookie_command_running_in(WebContentClient const& client) const
{
    for (auto const& command : m_running_webdriver_commands) {
        if (&command.page->client() == &client && command.cookie_document_url.has_value())
            return command.cookie_document_url;
    }
    return {};
}

bool ViewImplementation::is_running_webdriver_window_command_in(WebContentPage const& page) const
{
    for (auto const& command : m_running_webdriver_commands) {
        if (command.page.ptr() == &page && command.protocol == WebDriverProtocol::Classic
            && command.name.is_one_of("set_window_rect"sv, "maximize_window"sv, "minimize_window"sv, "fullscreen_window"sv))
            return true;
    }
    return false;
}

void ViewImplementation::prepare_page_for_navigable(WebContentPage& page)
{
    send_tab_state(page);
    page.async_set_document_cookie_version_buffer(m_document_cookie_version_buffer);
    // The page's sound plays while it hosts the tab's documents, unless the tab is muted.
    page.client().set_audio_playback_mute_state(page.id(), m_mute_state);
    page.client().authorize_audio_playback(page.id());
}

void ViewImplementation::prepare_page_for_tab(WebContentPage& page)
{
    prepare_page_for_navigable(page);
    // The window handle names the tab to WebDriver, and the viewport is the tab's: both belong to the page displaying
    // it, whose traversable is local.
    page.async_set_window_handle(m_window_handle);
    if (m_is_extension_background_page)
        page.async_set_top_level_traversable_is_closable_by_script(false);
    else if (traversable().is_created_by_web_content())
        page.async_set_top_level_traversable_is_closable_by_script(true);
    if (m_is_extension_background_page)
        page.async_set_extension_view(Web::WebExtensions::ExtensionViewType::BackgroundPage, {}, ExtensionTabs::window_id_of(*this));
    else if (m_extension_sidebar_window.has_value())
        page.async_set_extension_view(Web::WebExtensions::ExtensionViewType::Sidebar, {}, m_extension_sidebar_window);
    else if (m_is_extension_popup)
        page.async_set_extension_view(Web::WebExtensions::ExtensionViewType::Popup, {}, ExtensionTabs::window_id_of(*this));
    else if (ExtensionTabs::is_tab(*this))
        page.async_set_extension_view(Web::WebExtensions::ExtensionViewType::Tab, view_id(), ExtensionTabs::window_id_of(*this));
    Application::the().update_compositor_context_scales_frames_to_fit(page.compositor_context_id(), m_scales_frames_to_fit);
    if (m_page_host)
        m_page_host->view_prepared_page({}, page);
    send_viewport_to_page(page);
    Application::the().update_compositor_viewport(page.compositor_context_id(), viewport_size().to_type<int>(), m_device_pixel_ratio);
}

void ViewImplementation::did_choose_page_to_display_document(Badge<CanonicalNavigable>, WebContentPage& page)
{
    // NB: The page that displays the tab already has it. Setting the breakpoints again would only double them, as they
    //     go by the names of their sources here.
    if (traversable().display_page() != &page)
        send_debugger_state_to_page(page);
}

void ViewImplementation::did_change_display_page(Badge<CanonicalNavigable>, RefPtr<WebContentPage> previous_page)
{
    // NB: The configuration may have changed since the page was chosen to display the document.
    if (m_debugger_is_attached && m_debugger_configuration.has_value() && !page_is_privileged(page()))
        page().async_configure_debugger(*m_debugger_configuration);
    display_page_changed(move(previous_page));
}

// The tab is displayed by the page hosting its document from now on.
void ViewImplementation::display_page_changed(RefPtr<WebContentPage> previous_page)
{
    auto new_page_id = page().id();
    Vector<u64> stale_close_preflight_requests;
    for (auto const& [request_id, request] : m_pending_close_preflight_requests) {
        if (request.page_id != new_page_id)
            stale_close_preflight_requests.append(request_id);
    }
    for (auto request_id : stale_close_preflight_requests) {
        if (auto request = m_pending_close_preflight_requests.take(request_id); request.has_value())
            request->on_complete(false);
    }

    // Only the outgoing page can take its screenshot.
    if (auto request_id = exchange(m_pending_screenshot_request_id, {}); request_id.has_value())
        Application::the().cancel_screenshot(*request_id);
    if (auto pending_screenshot = move(m_pending_screenshot))
        pending_screenshot->reject(Error::from_string_literal("The displayed page changed before taking the screenshot"));

    cancel_page_requests();
    m_is_leaving_paused_page = false;
    // NB: The nodes of the outgoing page mean nothing to another one.
    forget_inspected_element();
    // Neither do its layers and the nodes that own them, and another page may use the same numbers for its own.
    if (auto layers = exchange(m_latest_compositor_layers, {}); layers.has_value() && m_on_compositor_layers_for_devtools) {
        layers->layers.clear();
        layers->effect_groups.clear();
        m_on_compositor_layers_for_devtools(*layers);
    }
    m_owners_of_visual_context_nodes = {};
    m_ids_of_hidden_compositor_layers.clear();
    m_ids_of_selected_compositor_layers.clear();
    m_id_of_hovered_compositor_layer.clear();
    auto& layers_options = m_compositor_layers_options_of_devtools;
    layers_options.hidden_layer_ids.clear();
    layers_options.selected_layer_ids.clear();
    layers_options.hovered_layer_id.clear();
    layers_options.layer_names.clear();

    // NB: There is no previous page after a crash, which ends a pause too.
    if (m_debugger_paused) {
        set_debugger_paused(false);
        if (on_debugger_resumed)
            on_debugger_resumed();
    }

    auto& page = this->page();
    if (previous_page) {
        // NB: The page has no hovered link and cannot clear the outgoing page's status label.
        if (on_link_unhover)
            on_link_unhover();
        m_debugger_overlay_pointer_state.reset();
        reset_page_media_state();

        // Keep showing the outgoing page until the page paints its first frame.
        m_backing_stores->keep_front_as_backup();
        if (previous_page->is_open()) {
            Application::the().update_compositor_context_visibility(previous_page->compositor_context_id(), Web::HTML::VisibilityState::Hidden);
            previous_page->async_set_has_devtools_client(false);
            if (m_debugger_is_attached)
                previous_page->async_detach_debugger();
            if (on_dom_changes_received)
                previous_page->async_set_listen_for_dom_changes(false);
        }
    }
    m_backing_stores->clear();
    if (auto backing_stores = page.take_presented_backing_stores(); backing_stores.has_value())
        install_backing_stores(move(backing_stores->bitmap_ids), move(backing_stores->backing_stores));

    // NB: The page reports its color only when that changes, which can be before the tab displays it.
    if (auto color = page.background_color(); color.has_value())
        set_page_background_color(*color);

    auto compositor_context_id = page.compositor_context_id();
    Application::the().update_compositor_context_scales_frames_to_fit(compositor_context_id, m_scales_frames_to_fit);
    if (m_page_host)
        m_page_host->display_page_of_view_changed({}, *this);
    else
        PageHost::display_page_of_view_without_host_changed({}, page);
    Application::the().update_compositor_viewport(compositor_context_id, viewport_size().to_type<int>(), m_device_pixel_ratio);
    Application::the().update_compositor_context_visibility(compositor_context_id, traversable().system_visibility_state());
    Application::the().update_compositor_context_presents_from_cpu_memory(compositor_context_id, m_presents_from_cpu_memory);
    page.async_update_visibility_state(traversable().id(), traversable().system_visibility_state());

    // An assistive technology's interest is per-page state in WebContent, and a cross-site navigation moves the display
    // page to another process. So ask the new page for its tree too, or the assistive technology keeps the outgoing
    // page's tree for good. Blink hands every new RenderFrameHost the AX mode (RenderFrameHostImpl::
    // UpdateAccessibilityMode), Gecko activates a11y in each content process it starts (ContentParent::SendActivateA11y),
    // and WebKit re-registers its accessibility tokens with the process that takes over the page (WebPageProxy::
    // registerUIProcessAccessibilityTokens).
    if (m_accessibility_tree_requested)
        page.async_request_accessibility_tree();

    // DevTools inspects the page that displays the tab, and no other. A client that took the console's messages or
    // errors takes those of this page too.
    page.async_set_has_devtools_client(m_devtools_connected);
    if (on_dom_changes_received)
        page.async_set_listen_for_dom_changes(true);
    if (m_devtools_takes_console_messages || m_devtools_takes_console_errors)
        page.async_start_sending_console_output(m_devtools_takes_console_messages, m_devtools_takes_console_errors);
    handle_resize();
    update_ui_overlays();

    if (previous_page && &previous_page->client() != &page.client() && on_web_content_process_change_for_cross_site_navigation)
        on_web_content_process_change_for_cross_site_navigation();
    dump_session_history("display-page-changed"sv);
}

void ViewImplementation::did_lose_page(Badge<CanonicalTraversable>, WebContentPage& page, WebContentProcessLost process_lost)
{
    if (m_file_picker_page.ptr() == &page)
        withdraw_file_picker();
    if (m_color_picker_page.ptr() == &page)
        withdraw_color_picker();
    if (m_date_picker_page.ptr() == &page)
        withdraw_date_picker();
    if (m_select_dropdown_page.ptr() == &page)
        close_select_dropdown();

    if (process_lost == WebContentProcessLost::Yes && is_running_webdriver_input_command_in(page) && m_webdriver_input_commands.first().command.name != "element_click"sv) {
        m_webdriver_input_state = JsonValue {};
        m_webdriver_input_state_was_lost = true;
        auto queued = move(m_webdriver_input_commands);
        m_webdriver_input_commands.append(queued.take_first());
        for (auto const& command : queued)
            Application::the().complete_webdriver_content_command(command.command_id, Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::UnknownError, "Input state was lost while waiting for input"sv));
        auto command_id = m_webdriver_input_commands.first().command_id;
        if (auto running = find_value(m_running_webdriver_commands, [&](auto const& command) { return command.id == command_id; }); running.has_value())
            running->node.remove();
        m_webdriver_commands_waiting_for_a_document.remove(command_id);
        complete_webdriver_input_command(command_id, Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::UnknownError, "Input host was lost while executing the command"sv));
    }
    Vector<u64> lost_close_preflight_requests;
    for (auto const& [request_id, request] : m_pending_close_preflight_requests) {
        if (request.page_id == page.id())
            lost_close_preflight_requests.append(request_id);
    }
    for (auto request_id : lost_close_preflight_requests) {
        if (auto request = m_pending_close_preflight_requests.take(request_id); request.has_value())
            request->on_complete(false);
    }

    // The requests of the display page end together when the page changes or its process dies.
    if (traversable().display_page() == &page)
        return;

    for (auto it = m_running_webdriver_commands.begin(); it != m_running_webdriver_commands.end();) {
        auto& command = *it;
        if (command.page.ptr() != &page) {
            ++it;
            continue;
        }
        it.erase();
        if (process_lost == WebContentProcessLost::No && complete_webdriver_content_command_after_navigation(command))
            continue;
        complete_webdriver_input_command(command.id, Web::WebDriver::Error::from_code(error_code_for_a_navigable_that_is_gone(command.protocol), "Browsing context was discarded while executing the command"sv));
    }
}

void ViewImplementation::move_pending_webdriver_commands_to_new_host(Badge<CanonicalNavigable>, Web::HTML::CrossProcessId navigable_id, WebContentPage& old_host, WebContentPage& new_host)
{
    if (&old_host == &new_host || !new_host.is_open())
        return;

    for (auto& command : m_running_webdriver_commands) {
        if (command.page.ptr() != &old_host || command.navigable_id != navigable_id)
            continue;
        if (!webdriver_content_command_outlives_its_page(command.name))
            continue;

        // Only one input command can run at a time.
        command.node.remove();
        auto wait = make<RunningWebDriverCommand>(command.id, new_host, command.name, navigable_id, command.protocol);
        wait->only_waits_for_navigation = true;
        send_webdriver_content_command(move(wait), {}, {}, {});
        return;
    }
}

// https://w3c.github.io/webdriver/#dfn-element-click
// The click has been dispatched by the time the navigation it started takes the page away, so only step 11, waiting
// for that navigation to complete, remains.
bool ViewImplementation::webdriver_content_command_outlives_its_page(StringView name)
{
    // NB: Element Click only mutates a fresh temporary pointer source and removes that source and its cancel
    //     records before waiting for navigation. The canonical input state remains unchanged across this handoff.
    return name == "element_click"sv;
}

bool ViewImplementation::complete_webdriver_content_command_after_navigation(RunningWebDriverCommand const& command)
{
    if (!webdriver_content_command_outlives_its_page(command.name))
        return false;

    wait_for_webdriver_navigation_completion(Application::the().webdriver_page_load_timeout(), [weak_this = make_weak_ptr(), command_id = command.id](Web::WebDriver::Response response) {
        if (!weak_this || weak_this->m_webdriver_input_commands.is_empty() || weak_this->m_webdriver_input_commands.first().command_id != command_id)
            return;
        weak_this->complete_webdriver_input_command(command_id, move(response));
    });
    return true;
}

void ViewImplementation::did_set_webdriver_current_browsing_context(Badge<WebContentPage>, WebContentPage const& page, u64 command_id, Web::HTML::CrossProcessId navigable_id)
{
    if (!any_of(m_running_webdriver_commands, [&](auto const& command) { return command.id == command_id && command.page.ptr() == &page; }))
        return;

    auto navigable = traversable().find(navigable_id);
    if (!navigable.has_value() || (navigable->parent() && navigable->reporting_page() != &page))
        return;
    set_webdriver_current_browsing_context(*navigable);
}

void ViewImplementation::set_webdriver_current_browsing_context_to_top_level()
{
    set_webdriver_current_browsing_context(traversable());
}

// https://w3c.github.io/webdriver/#dfn-set-the-current-browsing-context
void ViewImplementation::set_webdriver_current_browsing_context(CanonicalNavigable const& navigable)
{
    if (!navigable.parent()) {
        m_webdriver_current_navigable_id = {};
        m_webdriver_current_parent_navigable_id = {};
        return;
    }

    // 1. Set session's current browsing context to context.
    m_webdriver_current_navigable_id = navigable.id();

    // 2. Set the session's current parent browsing context to the parent browsing context of context, if that context
    //    exists, or null otherwise.
    m_webdriver_current_parent_navigable_id = navigable.parent()->id();
}

// 11.7 Switch To Parent Frame, https://w3c.github.io/webdriver/#dfn-switch-to-parent-frame
void ViewImplementation::switch_webdriver_to_parent_frame(Function<void(Web::WebDriver::Response)> on_complete)
{
    // 1. If session's current browsing context is already the top-level browsing context:
    if (!m_webdriver_current_navigable_id.has_value()) {
        // 1. If session's current browsing context is no longer open, return error with error code no such window.
        // NB: The view is the current top-level browsing context, so it is open.

        // 2. Return success with data null.
        on_complete(JsonValue {});
        return;
    }

    // 2. If session's current parent browsing context is no longer open, return error with error code no such window.
    if (!m_webdriver_current_parent_navigable_id.has_value() || !traversable().find(*m_webdriver_current_parent_navigable_id).has_value()) {
        on_complete(Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::NoSuchWindow, "Window not found"sv));
        return;
    }

    // 3. Try to handle any user prompts with session.
    run_webdriver_user_prompt_handling([weak_this = make_weak_ptr(), on_complete = move(on_complete)](Web::WebDriver::Response response) mutable {
        if (response.is_error() || !weak_this) {
            on_complete(move(response));
            return;
        }

        // 4. If session's current parent browsing context is not null, set the current browsing context with session and
        //    current parent browsing context.
        if (auto parent = weak_this->traversable().find(*weak_this->m_webdriver_current_parent_navigable_id); parent.has_value())
            weak_this->set_webdriver_current_browsing_context(*parent);

        // FIXME: 5. Update any implementation-specific state that would result from the user selecting session's current browsing context for interaction, without altering OS-level focus.

        // 6. Return success with data null.
        on_complete(JsonValue {});
    });
}

void ViewImplementation::did_close_browsing_context(Badge<WebContentPage>)
{
    finish_closing_browsing_context();
}

void ViewImplementation::close_discarded_tab_for_webdriver(Function<void(Web::WebDriver::Response)> on_complete)
{
    // The page is gone, but closing the last tab can still require a decision about downloads.
    // Keep the handle until the UI commits to removing the tab, just as for tabs.remove().
    ExtensionTabs::request_tab_close(*this, [weak_this = make_weak_ptr(), on_complete = move(on_complete)](bool closed) {
        if (!closed)
            return on_complete(Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::UnknownError, "The tab was not closed"sv));

        // Concurrent close requests share the same decision. Only the first has to report the close.
        if (!weak_this || weak_this->m_window_handle.is_empty())
            return on_complete(JsonValue {});

        // Retire the handle before replying so Get Window Handles immediately after a BiDi close
        // no longer lists this tab. The last window is special since retiring it ends the session
        // and cancels outstanding commands.
        bool is_last_window = !any_of(all_views(), [&](auto const& entry) {
            auto* view = entry.value;
            return view != weak_this.ptr() && view->is_exposed_to_webdriver() && !view->handle().is_empty();
        });
        if (is_last_window)
            on_complete(JsonValue {});
        if (weak_this)
            weak_this->finish_closing_browsing_context();
        if (!is_last_window)
            on_complete(JsonValue {});
    });
}

void ViewImplementation::finish_closing_browsing_context()
{
    ExtensionIdentity::view_will_close(*this);
    ExtensionOmnibox::view_will_close(*this);
    discard_webdriver_input_commands();

    // A response can arrive before the UI releases the view. Stop the navigation now so it
    // cannot try to place its document in the page whose browsing context just closed.
    traversable().clear_ongoing_navigation();

    // https://html.spec.whatwg.org/multipage/document-sequences.html#destroy-a-top-level-traversable
    // 6. Invoke WebDriver BiDi navigable destroyed with traversable.
    auto* webdriver_bidi = WebDriverBiDi::the();
    if (webdriver_bidi && !m_window_handle.is_empty() && is_exposed_to_webdriver())
        webdriver_bidi->navigable_destroyed(traversable());

    auto window_handle = move(m_window_handle);

    // Both a headless parent and the UI can retain a closed view. Stop routing commands to it immediately.
    unregister_view();
    did_unregister_view_id();
    traversable().discard_pending_host();
    traversable().discard_representing_pages();

    if (!window_handle.is_empty() && is_exposed_to_webdriver()) {
        Application::the().notify_webdriver_window_closed(window_handle);
        if (webdriver_bidi)
            webdriver_bidi->top_level_traversable_did_close(window_handle);
    }

    end_requests_after_window_close();
}

void ViewImplementation::end_requests_after_window_close()
{
    cancel_page_requests();
    auto commands_waiting_for_a_document = move(m_webdriver_commands_waiting_for_a_document);
    fail_webdriver_content_commands_after_window_close(commands_waiting_for_a_document);

    auto pending_navigation_completion_requests = move(m_pending_webdriver_navigation_completion_requests);
    for (auto& request : pending_navigation_completion_requests) {
        if (request.value->timer)
            request.value->timer->stop();
        request.value->on_complete(Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::NoSuchWindow, "Window closed while waiting for navigation"sv));
    }
}

void ViewImplementation::run_webdriver_user_prompt_handling(Function<void(Web::WebDriver::Response)> on_complete)
{
    handle_lost_web_content_process();

    // Neither a crashed nor a discarded document can have a user prompt. In the latter case the
    // page is already closed and the navigation itself will create its replacement.
    if (m_crash_state.has_value() || m_document_discarded || has_lost_stand_in_page()) {
        on_complete(JsonValue {});
        return;
    }

    page().async_run_webdriver_user_prompt_handling(m_page_requests.track([this, on_complete = move(on_complete)](IPC::ReplyOr<Web::WebDriver::Response> reply) {
        if (!reply.is_error())
            on_complete(reply.release_value());
        else if (!all_views().contains(m_view_id))
            on_complete(Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::NoSuchWindow, "Window closed while handling user prompts"sv));
        else
            on_complete(Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::UnknownError, reply.error() == IPC::ReplyError::PeerDisconnected ? "WebContent crashed while handling user prompts"sv : "WebContent was replaced while handling user prompts"sv));
    }));
}

void ViewImplementation::did_open_user_prompt(Badge<WebContentPage>)
{
    end_extension_discard();
    complete_webdriver_navigation();
}

Optional<ViewImplementation&> ViewImplementation::find_view_by_handle(StringView handle)
{
    for (auto& view : all_views()) {
        if (view.value->handle() == handle)
            return *view.value;
    }
    return {};
}

void ViewImplementation::load_for_webdriver_navigation(URL::URL const& url)
{
    auto navigation = traversable().prepare_navigation(url);
    clear_deferred_first_load();
    if (!ensure_page_to_load_in())
        return;
    prepare_for_navigation_after_crash(navigation, WebContentPage::UserAgent {}, ShowPendingURL::No);
    traversable().begin_navigation(move(navigation), WebContentPage::UserAgent {});
}

void ViewImplementation::did_start_webdriver_navigation()
{
    set_loading_state(true);
    begin_webdriver_navigation(WebDriverNavigationCompletionSource::Load);
}

void ViewImplementation::wait_for_webdriver_navigation_completion(Optional<u64> page_load_timeout, Function<void(Web::WebDriver::Response)> on_complete)
{
    if (!m_webdriver_navigation_observation.has_value()) {
        on_complete(JsonValue {});
        return;
    }

    auto request_id = m_next_webdriver_navigation_completion_request_id++;
    auto request = make<WebDriverNavigationCompletionRequest>();
    request->on_complete = move(on_complete);
    m_pending_webdriver_navigation_completion_requests.set(request_id, move(request));

    if (page_load_timeout.has_value()) {
        auto timer_interval = *page_load_timeout > NumericLimits<int>::max() ? NumericLimits<int>::max() : static_cast<int>(*page_load_timeout);
        auto timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(timer_interval), [this, request_id] {
            complete_webdriver_navigation_completion(request_id, Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::Timeout, "Navigation timed out"sv));
        });
        timer->start();
        m_pending_webdriver_navigation_completion_requests.get(request_id).value()->timer = move(timer);
    }
}

void ViewImplementation::complete_webdriver_navigation_completion(u64 request_id, Web::WebDriver::Response response)
{
    auto maybe_request = m_pending_webdriver_navigation_completion_requests.take(request_id);
    if (!maybe_request.has_value())
        return;

    auto request = maybe_request.release_value();
    if (request->timer)
        request->timer->stop();
    request->on_complete(move(response));
}

void ViewImplementation::begin_webdriver_navigation(WebDriverNavigationCompletionSource completion_source, Optional<Web::HTML::CrossProcessId> history_operation_id)
{
    m_webdriver_navigation_observation = WebDriverNavigationObservation {
        .completion_source = completion_source,
        .history_operation_id = history_operation_id,
    };
}

void ViewImplementation::complete_webdriver_navigation()
{
    if (!m_webdriver_navigation_observation.has_value())
        return;

    m_webdriver_navigation_observation.clear();

    Vector<u64> request_ids;
    request_ids.ensure_capacity(m_pending_webdriver_navigation_completion_requests.size());
    for (auto const& request : m_pending_webdriver_navigation_completion_requests)
        request_ids.unchecked_append(request.key);

    auto view_id = m_view_id;
    for (auto request_id : request_ids) {
        Core::EventLoop::current().deferred_invoke([view_id, request_id] {
            auto view = ViewImplementation::find_view_by_id(view_id);
            if (!view.has_value())
                return;
            view->complete_webdriver_navigation_completion(request_id, JsonValue {});
        });
    }
}

void ViewImplementation::complete_webdriver_history_traversal(Web::HTML::CrossProcessId operation_id)
{
    if (!m_webdriver_navigation_observation.has_value() || m_webdriver_navigation_observation->history_operation_id != operation_id)
        return;

    auto& observation = *m_webdriver_navigation_observation;
    switch (observation.completion_source) {
    case WebDriverNavigationCompletionSource::HistoryTraversal:
        complete_webdriver_navigation();
        break;
    // A crash recovery is over once both its traversal and the load it starts are.
    case WebDriverNavigationCompletionSource::CrashRecovery:
        observation.history_operation_completed = true;
        if (observation.load_completed)
            complete_webdriver_navigation();
        break;
    case WebDriverNavigationCompletionSource::Load:
        break;
    }
}

JsonValue ViewImplementation::webdriver_session_history() const
{
    JsonObject serialized;
    serialized.set("currentURL"sv, url().serialize());
    serialized.set("displayedURL"sv, m_displayed_url.serialize());
    serialized.set("title"sv, m_title.to_utf8());
    serialized.set("webContentProcessID"sv, page().is_open() ? JsonValue { page().client().pid() } : JsonValue {});
    serialized.set("backButtonEnabled"sv, m_can_navigate_back);
    serialized.set("forwardButtonEnabled"sv, m_can_navigate_forward);
    serialized.set("crashOverlayActive"sv, crash_overlay_active());
    serialized.set("hasOnlyTopLevelUsedSteps"sv, traversable().session_history().has_only_top_level_used_steps());

    serialized.set("currentUsedStepIndex"sv, traversable().session_history().current_used_step_index());

    if (auto traversal = traversable().browser_history_traversal_for_testing(); traversal.has_value()) {
        JsonObject pending_traversal;
        pending_traversal.set("targetStep"sv, traversal->target_step);
        pending_traversal.set("targetStepIndex"sv, traversal->target_step_index);
        pending_traversal.set("willChangeTopLevelEntry"sv, traversal->changes_top_level_entry);
        pending_traversal.set("stage"sv, CanonicalTraversable::browser_history_traversal_stage_to_string(traversal->stage));
        serialized.set("pendingSessionHistoryTraversal"sv, move(pending_traversal));
    } else {
        serialized.set("pendingSessionHistoryTraversal"sv, JsonValue {});
    }

    serialized.set("entries"sv, history_json_entries(traversable().session_history()));
    serialized.set("usedSteps"sv, history_json_steps(traversable().session_history()));
    return serialized;
}

String ViewImplementation::ui_process_session_history_for_testing(Badge<WebContentPage>) const
{
    return webdriver_session_history().serialized();
}

void ViewImplementation::update_navigation_action_state()
{
    auto effective_current_index = traversable().effective_current_session_history_step_index();
    auto can_navigate_back = effective_current_index > 0;
    auto can_navigate_forward = effective_current_index + 1 < traversable().session_history().used_step_count();
    if (can_navigate_back == m_can_navigate_back && can_navigate_forward == m_can_navigate_forward)
        return;
    m_can_navigate_back = can_navigate_back;
    m_can_navigate_forward = can_navigate_forward;
    did_change_state();
}

void ViewImplementation::recover_current_session_history_entry_with_history_operation()
{
    m_history_visit_transition_for_next_load = HistoryVisitTransition::Restore;
    begin_webdriver_navigation(WebDriverNavigationCompletionSource::CrashRecovery);
    traversable().recover_from_web_content_process_crash();
}

void ViewImplementation::reconstruct_current_session_history_entry_with_history_operation(StringView reason)
{
    m_history_visit_transition_for_next_load = HistoryVisitTransition::Restore;
    begin_webdriver_navigation(WebDriverNavigationCompletionSource::HistoryTraversal);
    traversable().reconstruct_the_history_to_step(traversable().session_history().current_step());
    dump_session_history(reason);
}

SessionHistorySnapshot ViewImplementation::session_history_snapshot() const
{
    auto const& session_history = traversable().session_history();
    auto entries = session_history.entries();

    // NB: The entries leave out the histories of frames, so a step that only a frame has an entry for is left out too.
    Vector<i32> steps_of_entries;
    steps_of_entries.ensure_capacity(entries.size());
    for (auto const& entry : entries)
        steps_of_entries.unchecked_append(entry.step);

    return SessionHistorySnapshot {
        .entries = move(entries),
        .used_steps = move(steps_of_entries),
        .current_used_step_index = session_history.current_top_level_entry_index(),
        .document_states_holding_local_file_content = session_history.document_states_holding_local_file_content(),
    };
}

ErrorOr<void> ViewImplementation::restore_session_history_from_snapshot(SessionHistorySnapshot snapshot)
{
    TRY(traversable().restore_session_history_from_ui_snapshot(move(snapshot)));

    reconstruct_current_session_history_entry_with_history_operation("restored-session-history-from-ui-snapshot"sv);
    update_navigation_action_state();
    return {};
}

bool ViewImplementation::copy_session_history_from(ViewImplementation const& source)
{
    if (source.session().id() != session().id())
        return false;
    if (!source.traversable().session_history().current_entry().document_state->ever_populated)
        return false;

    traversable().copy_session_history_from(source.traversable());
    reconstruct_current_session_history_entry_with_history_operation("copied-session-history-of-another-tab"sv);
    update_navigation_action_state();
    return true;
}

namespace {

struct DiscardedTabState {
    u64 session_id;
    // NB: sessionStorage lasts as long as the tab, so a page must find it again when the tab is loaded again.
    NonnullOwnPtr<StorageJar> session_storage;
    Web::HTML::MuteState mute_state { Web::HTML::MuteState::Unmuted };
    Optional<String> last_mute_extension_id;
    bool auto_discardable { true };
};

}

static HashMap<u64, DiscardedTabState>& discarded_tab_states()
{
    static NeverDestroyed<HashMap<u64, DiscardedTabState>> states;
    return *states;
}

void ViewImplementation::for_each_session_storage(BrowsingSession const& session, Function<void(StorageJar&)> const& callback)
{
    for_each_view([&](ViewImplementation& view) {
        if (&view.session() == &session && view.has_traversable())
            callback(view.traversable().session_storage());
        return IterationDecision::Continue;
    });
    // The copy kept for a discarded tab would otherwise bring the data back on activation.
    for (auto& [_, state] : discarded_tab_states()) {
        if (state.session_id == session.id())
            callback(*state.session_storage);
    }
}

// Both the UI's Duplicate Tab and tabs.duplicate() copy the source's state before loading its history.
// A discarded tab can be duplicated from the tab strip without loading the original.
void ViewImplementation::copy_tab_state_from(u64 source_id, bool discarded)
{
    auto copy = [&](Web::HTML::MuteState mute_state, Optional<String> const& muted_by) {
        if (mute_state == Web::HTML::MuteState::Muted)
            set_page_mute_state(mute_state, muted_by.value_or(String {}));
        // Copy each extension's session values on a best-effort basis. If the copy would exceed
        // its quota, the tab still opens and the other extensions still get their values.
        if (Application::has_extension_registry()) {
            for (auto const& extension : Application::extension_registry().extensions())
                extension->duplicate_tab_values(source_id, view_id());
        }
    };
    if (discarded) {
        auto state = discarded_tab_states().get(source_id);
        if (!state.has_value() || state->session_id != session().id())
            return;
        traversable().session_storage().clone_from(*state->session_storage);
        copy(state->mute_state, state->last_mute_extension_id);
        return;
    }
    auto source = find_view_by_id(source_id);
    // Resetting private browsing leaves the old views alive while the new session opens.
    if (!source.has_value() || &*source == this || source->is_private() != is_private() || source->session().id() != session().id())
        return;
    traversable().clone_session_storage_from(source->traversable());
    copy(source->page_mute_state(), source->last_mute_extension_id());
}

// Keep the tab and its traversable, including the session history and sessionStorage, but
// release the document and its frames. Like a crashed page, the closed page still identifies
// this tab's display page. Only a navigation or activation needs a new process.
void ViewImplementation::discard_document()
{
    auto& tab = traversable();
    auto& old_page = page();
    // Remove the children while the document hosting their containers can still be found.
    tab.remove_child_navigables_of(tab, tab.active_document());
    tab.set_page_standing_in_for_lost_document({}, old_page);
    m_document_discarded = true;
    old_page.client().close_page_of_closed_tab(old_page.id());
    cancel_page_requests();
    reset_page_media_state();
    m_backing_stores->clear();
    m_backing_stores->clear_backup();
    ExtensionTabs::view_did_change(*this);
    did_change_state();
}

static void show_why_page_cannot_be_saved(String const& why)
{
    dbgln("The page can't be saved:\n{}", why);
    constexpr size_t most_reasons_to_show = 12;
    auto reasons = MUST(why.split('\n'));
    auto text = MUST(String::join('\n', reasons.span().trim(most_reasons_to_show)));
    if (reasons.size() > most_reasons_to_show)
        text = MUST(String::formatted("{}\nand {} more", text, reasons.size() - most_reasons_to_show));
    Application::the().display_error_dialog(MUST(String::formatted("The page can't be saved:\n{}", text)));
}

void ViewImplementation::unload_page_to_disk()
{
    if (is_discarded() || m_page_keeper->is_saving())
        return;
    m_page_keeper->save([this](Optional<String> why_not_saved) {
        if (why_not_saved.has_value())
            show_why_page_cannot_be_saved(*why_not_saved);
        else
            discard_document();
    });
}

void ViewImplementation::add_page_to_snapshot_list(Function<void(bool was_added)> on_done)
{
    if (is_discarded() || m_page_keeper->is_saving())
        return on_done(false);
    m_page_keeper->add_page_to_snapshot_list([on_done = move(on_done)](Optional<String> why_not_added) {
        if (why_not_added.has_value())
            show_why_page_cannot_be_saved(*why_not_added);
        on_done(!why_not_added.has_value());
    });
}

void ViewImplementation::load_page_snapshot(String const& name)
{
    auto snapshot = is_private() == IsPrivate::Yes
        ? ErrorOr<PageSnapshotList::SnapshotToLoad> { Error::from_string_literal("a private window shows no pages from files") }
        : PageSnapshotList::open(name);
    if (snapshot.is_error()) {
        Application::the().display_error_dialog(MUST(String::formatted("The snapshot can't be loaded: {}", snapshot.error())));
        return;
    }
    m_page_keeper->load_snapshot(move(snapshot.value().page));
    load(traversable().prepare_navigation(snapshot.value().url, {}, Web::Bindings::NavigationHistoryBehavior::Auto), WebContentPage::BrowserUI {});
}

// The UI agrees to discard this tab. An extension discard leaves the view in place.
Optional<u64> ViewImplementation::keep_state_for_discarding(u64 generation)
{
    if (!m_discard_requested || generation != m_discard_generation)
        return {};
    if (m_discard_reason == DiscardReason::Extension) {
        // Ignore repeated UI answers, including a refusal while the pages are saving.
        ++m_discard_generation;
        save_history_for_discard();
        return {};
    }
    return commit_discard();
}

Optional<u64> ViewImplementation::commit_discard()
{
    // A child frame can finish navigating while the UI decides or the pages save
    // their history, even if the history queue is already empty again.
    auto documents_changed = m_discard_reason == DiscardReason::Extension && traversable().active_document_ids() != m_documents_to_discard;
    if (documents_changed || discard_blockers(m_discard_reason, MonotonicTime::now()) != DiscardBlockers::None) {
        end_discard_request();
        TabDiscarder::did_hide_a_tab();
        return {};
    }

    // A RequestServer that served only this tab keeps the connections and cache entries a page of the tab would use
    // again soon. The tab doesn't load its pages again until the user comes back to it, so the server can go with the
    // processes of the tab.
    for_each_process_that_discarding_ends([](WebContentClient& client) {
        auto const& bindings = client.request_server_site_bindings();
        for (auto const& top_level_site : bindings.top_level_sites()) {
            if (auto client_id = bindings.client_id_for(top_level_site); client_id.has_value())
                RequestServerManager::the().retire_without_delay_once_disconnected(*client_id);
        }
    });

    // A tab discarded by an extension stays in place. The UI leaves its view alone when it gets
    // no saved state to restore.
    if (m_discard_reason == DiscardReason::Extension) {
        discard_document();
        end_discard_request();
        return {};
    }

    auto session_storage = StorageJar::create();
    session_storage->clone_from(traversable().session_storage());
    DiscardedTabState state {
        .session_id = session().id(),
        .session_storage = move(session_storage),
        .mute_state = m_mute_state,
        .last_mute_extension_id = m_last_mute_extension_id,
        .auto_discardable = m_auto_discardable,
    };
    // View IDs are never reused. Keeping the state under this ID also lets the UI find a
    // successor tab while it has no view.
    discarded_tab_states().set(view_id(), move(state));
    ExtensionTabs::keep_tab_links(view_id());
    return view_id();
}

void ViewImplementation::unregister_view()
{
    if (!all_views().remove(m_view_id))
        return;

    // Pages can write to sessionStorage until they close. Take the final copy while leaving the live views.
    // A clear after that visits only the saved copy, so the destructor must not overwrite it again.
    if (auto state = discarded_tab_states().get(view_id()); state.has_value())
        state.value().session_storage->clone_from(traversable().session_storage());
}

void ViewImplementation::restore_state_of_discarded_tab(u64 discarded_tab_state_id)
{
    auto state = discarded_tab_states().take(discarded_tab_state_id);
    if (!state.has_value())
        return;
    traversable().session_storage().clone_from(*state->session_storage);
    m_mute_state = state->mute_state;
    m_last_mute_extension_id = move(state->last_mute_extension_id);
    m_auto_discardable = state->auto_discardable;
    ExtensionTabs::release_tab_links(discarded_tab_state_id, view_id());
    apply_page_mute_state();
}

void ViewImplementation::forget_state_of_discarded_tab(u64 discarded_tab_state_id)
{
    if (discarded_tab_states().remove(discarded_tab_state_id))
        ExtensionTabs::release_tab_links(discarded_tab_state_id, {});
}

static constexpr auto longest_unload_of_closed_tab = AK::Duration::from_seconds(5);

void ViewImplementation::destroy_after_unload(NonnullOwnPtr<ViewImplementation> owned_view)
{
    auto& view = *owned_view;
    if (!view.has_traversable() || !view.page().is_open() || ResponsivenessWatch::is_unresponsive(view.page().client()))
        return;
    // NB: A discarded tab is there for the user still, so its documents aren't told that it goes.
    if (discarded_tab_states().contains(view.view_id()))
        return;

    view.leave_browser();
    Application::the().views_being_unloaded().append(move(owned_view));

    view.on_close = [&view] {
        Core::deferred_invoke([weak_view = view.make_weak_ptr()] {
            if (!weak_view)
                return;
            auto& views = Application::the().views_being_unloaded();
            auto unloaded_view = views.take(*views.find_first_index_if([&](auto const& other) { return other.ptr() == weak_view.ptr(); }));
        });
    };
    view.m_unload_timer = Core::Timer::create_single_shot(longest_unload_of_closed_tab, [&view] {
        view.page().set_detached_close_pending(false);
        view.on_close();
    });
    view.m_unload_timer->start();

    // What the user sees or hears of the tab, and what it may record, ends now rather than with its documents.
    view.traversable().for_each_hosting_page([](WebContentPage& page) {
        page.client().revoke_audio_playback(page.id());
        page.client().update_capture_permissions();
        PictureInPictureManager::the().close_window_and_its_page(page);
    });

    view.m_was_asked_to_close = true;
    view.traversable().close_top_level_traversable(false);
}

bool ViewImplementation::capture_session_history_snapshot_for_testing(Badge<WebContentPage>)
{
    m_captured_session_history_snapshot_for_testing = session_history_snapshot();
    return true;
}

bool ViewImplementation::restore_captured_session_history_snapshot_for_testing(Badge<WebContentPage>)
{
    if (!m_captured_session_history_snapshot_for_testing.has_value())
        return false;

    auto result = restore_session_history_from_snapshot(m_captured_session_history_snapshot_for_testing.release_value());
    return !result.is_error();
}

void ViewImplementation::record_reported_session_history_for_testing(Badge<WebContentPage>)
{
    m_records_reported_session_history_for_testing = true;
    set_reports_session_history(true);
    notify_session_history_changed();
}

static Optional<size_t> current_top_level_history_entry_index_for_step(Vector<Web::HTML::SessionHistoryEntryDescriptor> const& entries, Optional<i32> current_step)
{
    if (!current_step.has_value())
        return {};

    Optional<size_t> current_entry_index;
    for (size_t i = 0; i < entries.size(); ++i) {
        if (entries[i].step > *current_step)
            break;
        current_entry_index = i;
    }
    return current_entry_index;
}

String ViewImplementation::reported_session_history_for_testing(Badge<WebContentPage>) const
{
    JsonObject serialized;
    if (!m_reported_session_history_for_testing.has_value())
        return serialized.serialized();

    auto const& reported = *m_reported_session_history_for_testing;
    auto const& history = reported.history;
    serialized.set("url"sv, reported.url.serialize());
    Optional<i32> current_step;
    if (history.current_used_step_index < history.used_steps.size())
        current_step = history.used_steps[history.current_used_step_index];
    serialized.set("entries"sv, history_json_entries(history.entries, current_top_level_history_entry_index_for_step(history.entries, current_step)));
    serialized.set("usedSteps"sv, history_json_steps(history.used_steps, history.current_used_step_index));
    return serialized.serialized();
}

void ViewImplementation::set_reports_session_history(bool reports_session_history)
{
    auto was_reporting = exchange(m_reports_session_history, reports_session_history);
    if (!reports_session_history || was_reporting || !has_traversable())
        return;

    // NB: A view that navigated before reporting began has nothing else coming to tell of that. One still on its first
    //     blank page has nothing to tell, and must not overwrite the history a restored tab is about to get.
    auto const& session_history = traversable().session_history();
    if (session_history.used_step_count() > 1 || !session_history.current_entry().url.equals(URL::about_blank()))
        notify_session_history_changed();
}

void ViewImplementation::notify_session_history_changed()
{
    if (m_on_extension_discard_complete && history_is_loading_a_document(traversable()))
        end_extension_discard();

    if (!m_reports_session_history)
        return;
    auto history = session_history_snapshot();
    auto url = traversable().session_history().current_entry().url;
    if (m_records_reported_session_history_for_testing)
        m_reported_session_history_for_testing = ReportedSessionHistory { history, url };
    did_change_session_history(history, url);
}

NonnullRefPtr<Core::Promise<Empty>> ViewImplementation::reset_state_for_testing()
{
    m_pending_test_state_reset = Core::Promise<Empty>::construct();
    // The algorithms this test control replaces run on the session history traversal queue. Keep that ordering by
    // sending the reset at its queue position, and hold the queue until WebContent returns the retained active
    // entry so canonical history is reset before anything queued behind the reset runs. WebContent also restores
    // automatic rendering before acknowledging the reset.
    traversable().append_history_queue_steps([this](NonnullRefPtr<Core::Promise<Empty>> promise) {
        m_pending_test_state_reset_queue_promise = move(promise);
        select_dropdown_closed({});
        page().reset_state_for_testing();
    });
    return *m_pending_test_state_reset;
}

void ViewImplementation::did_reset_state_for_testing(
    Badge<WebContentPage>, Web::HTML::SessionHistoryEntryDescriptor active_entry)
{
    auto promise = move(m_pending_test_state_reset);
    traversable().reset_session_history_for_testing(move(active_entry));
    m_webdriver_navigation_observation.clear();
    // The reset installed the process's own active entry as the canonical current entry.
    traversable().active_document().set_host(page());
    update_navigation_action_state();

    if (auto queue_promise = move(m_pending_test_state_reset_queue_promise))
        queue_promise->resolve({});
    if (promise)
        promise->resolve({});
}

void ViewImplementation::dump_session_history(StringView reason) const
{
    if (!history_debug_enabled())
        return;

    auto traversal = traversable().browser_history_traversal_for_testing();

    Optional<URL::URL> loading_url;
    if (auto navigation = traversable().uncommitted_navigation())
        loading_url = navigation->current_url();

    // The page displaying the tab can have lost its process, as when a crash recovery ends.
    auto const* connection = page().routed_connection();
    dbgln("[History] UI session history page={} pid={} reason={} url='{}' uncommitted_navigation={} loading_url={} pending_traversal_target={} pending_traversal_stage={} queued_same_document_entries={} back={} forward={} entries={}",
        page().id(),
        connection ? connection->pid() : -1,
        reason,
        url(),
        traversable().has_uncommitted_navigation(),
        loading_url,
        traversal.has_value() ? Optional<i32> { traversal->target_step } : Optional<i32> {},
        traversal.has_value() ? CanonicalTraversable::browser_history_traversal_stage_to_string(traversal->stage) : "none"sv,
        traversable().queued_same_document_session_history_entries_for_debug(),
        m_can_navigate_back,
        m_can_navigate_forward,
        history_log_entries(traversable().session_history()));
}

void ViewImplementation::discard_input_for_web_content_process_crash()
{
    // Discard the whole tab's input before closing the display page can close child pages in surviving processes.
    m_pending_input_events.clear();
    m_inputs_to_open_links_in_new_tabs.clear();
}

ViewImplementation::CrashState ViewImplementation::crash_state_for_web_content_process_crash() const
{
    auto failed_url = url();
    if (auto browser_ui_load_url = this->browser_ui_load_url(); browser_ui_load_url.has_value())
        failed_url = *browser_ui_load_url;
    Optional<NavigationToRetry> navigation_to_retry;
    if (traversable().session_history().current_entry().url != failed_url) {
        auto navigation = traversable().uncommitted_navigation();
        if (!navigation)
            navigation = traversable().navigation_being_finalized();
        if (navigation && navigation->current_url() == failed_url)
            navigation_to_retry = navigation_to_retry_for(*navigation);
        if (!navigation_to_retry.has_value())
            navigation_to_retry = NavigationToRetry { traversable().prepare_navigation(failed_url), WebContentPage::UserAgent {} };
    }

    return { .failed_url = move(failed_url), .navigation_to_retry = move(navigation_to_retry) };
}

void ViewImplementation::did_lose_web_content_process(WebContentCrashReason reason, CrashState crash_state)
{
    m_lost_web_content_process = LostWebContentProcess { reason, move(crash_state) };
}

// A lost process can be noticed while another one is being launched, so its tab handles the loss on a later turn of the
// event loop, or before it next navigates: handling the loss ends the navigation that the tab has then.
void ViewImplementation::handle_lost_web_content_process()
{
    if (auto lost = exchange(m_lost_web_content_process, {}); lost.has_value())
        handle_web_content_process_crash(lost->reason, move(lost->crash_state));
}

void ViewImplementation::handle_web_content_process_crash(WebContentCrashReason crash_reason, CrashState crash_state)
{
    set_loading_state(false);
    traversable().clear_ongoing_navigation();
    traversable().clear_active_document_load();

    discard_webdriver_input_commands(true);
    auto pending_crash_commands = move(m_webdriver_commands_awaiting_crash);
    if (auto* webdriver_bidi = WebDriverBiDi::the())
        webdriver_bidi->top_level_traversable_did_crash(traversable());

    m_webdriver_navigation_observation.clear();
    auto pending_navigation_completion_requests = move(m_pending_webdriver_navigation_completion_requests);
    for (auto& request : pending_navigation_completion_requests) {
        if (request.value->timer)
            request.value->timer->stop();
        request.value->on_complete(Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::UnknownError, "WebContent crashed while waiting for navigation"sv));
    }

    enum class RecoveryMode {
        ShowOverlay,
        Restore,
        PrepareForNextNavigation,
    };

    auto recovery_mode = RecoveryMode::ShowOverlay;
    if (auto const& headless_mode = Application::browser_options().headless_mode; headless_mode.has_value())
        recovery_mode = *headless_mode == HeadlessMode::Test ? RecoveryMode::PrepareForNextNavigation : RecoveryMode::Restore;
    if (crash_reason == WebContentCrashReason::CouldNotLoadSavedPage)
        recovery_mode = RecoveryMode::Restore;

    if (recovery_mode == RecoveryMode::ShowOverlay) {
        if (crash_reason == WebContentCrashReason::ExceededMemoryLimit)
            dbgln("\033[31;1mWebContent process was ended for its memory use!\033[0m Last page loaded: {}", crash_state.failed_url);
        else
            dbgln("\033[31;1mWebContent process crashed!\033[0m Last page loaded: {}", crash_state.failed_url);
    }

    // The user or a script asked for another page while the tab was on its way to the lost one, so it goes on to that.
    if (traversable().has_waiting_navigation_away_from_lost_document())
        recovery_mode = RecoveryMode::PrepareForNextNavigation;

    reset_page_media_state();

    constexpr size_t max_reasonable_crash_count = 5U;
    auto crashed_repeatedly = false;
    // NB: A saved page is only tried once, and what is loaded after that is not from its file.
    if (recovery_mode == RecoveryMode::Restore && crash_reason != WebContentCrashReason::CouldNotLoadSavedPage) {
        // Only count crashes since the last explicit navigation towards the loop limit. Explicitly triggered crashes may
        // happen close together without indicating that automatic restoration is crash-looping.
        if (!pending_crash_commands.is_empty())
            m_crash_count = 0;
        crashed_repeatedly = ++m_crash_count >= max_reasonable_crash_count;
    }

    // On a system shutdown, a tab's process can exit before the browser does, and a quitting browser needs no new one.
    if (Core::EventLoop::current().was_exit_requested())
        return;

    // Closing the tab can destroy this view, so it's closed on a later turn of the event loop.
    if (!respawn_web_content_process_after_crash()) {
        if (auto request_id = exchange(m_pending_screenshot_request_id, {}); request_id.has_value())
            Application::the().cancel_screenshot(*request_id);
        if (auto pending_screenshot = move(m_pending_screenshot))
            pending_screenshot->reject(Error::from_string_literal("The tab closed before taking the screenshot"));
        m_webdriver_commands_awaiting_crash = move(pending_crash_commands);
        finish_closing_browsing_context();
        Core::deferred_invoke([weak_view = make_weak_ptr()] {
            if (weak_view && weak_view->on_close)
                weak_view->on_close();
        });
        return;
    }

    // A repeatedly crashing headless page is left dormant so the next WebDriver test or explicit navigation can
    // proceed without feeding an automatic restore loop. So is a page that was ended for its memory use, because
    // the restored page would grow to the limit again.
    auto restores_page = page().is_open() && !crashed_repeatedly && crash_reason != WebContentCrashReason::ExceededMemoryLimit;
    if (recovery_mode == RecoveryMode::Restore && restores_page) {
        recover_current_session_history_entry_with_history_operation();
    } else if (recovery_mode == RecoveryMode::ShowOverlay) {
        traversable().abandon_history_operations();
        // The crash screen keeps what it offers to reload if only the page standing in for the lost document was lost.
        if (!m_crash_state.has_value() || m_crash_state->recovery_started || !has_lost_stand_in_page()) {
            crash_state.exceeded_memory_limit = crash_reason == WebContentCrashReason::ExceededMemoryLimit;
            set_crash_state(move(crash_state));
        }
    } else {
        traversable().abandon_history_operations();
    }

    for (auto command_id : pending_crash_commands)
        complete_webdriver_input_command(command_id, JsonValue {});
}

bool ViewImplementation::respawn_web_content_process_after_crash()
{
    // A queued test-state reset awaiting the crashed process's reply can never complete.
    if (auto queue_promise = move(m_pending_test_state_reset_queue_promise))
        queue_promise->resolve({});
    cancel_all_native_geolocation_requests();
    // Don't keep a stale backup bitmap around.
    m_backing_stores->clear_backup();

    // A process that ends before it hosts a document would be likely to end again, and again. So the tab gets its next
    // process only once it has something to load.
    return has_lost_stand_in_page() || create_page_for_lost_document();
}

bool ViewImplementation::has_lost_stand_in_page() const
{
    return traversable().has_page_standing_in_for_lost_document() && !page().is_open();
}

bool ViewImplementation::loads_page_after_crash() const
{
    if (!page().is_open())
        return false;
    if (traversable().has_waiting_navigation_away_from_lost_document() || traversable().has_uncommitted_navigation())
        return true;
    return m_webdriver_navigation_observation.has_value()
        && m_webdriver_navigation_observation->completion_source == WebDriverNavigationCompletionSource::CrashRecovery;
}

// A new process stands in for the lost document until the traversal activates one.
bool ViewImplementation::create_page_for_lost_document()
{
    auto page = traversable().obtain_page_to_host_traversable({});
    if (page.is_error()) {
        warnln("Unable to launch a WebContent process for the tab: {}", page.error());
        return false;
    }
    traversable().set_page_standing_in_for_lost_document({}, page.release_value());
    send_debugger_state_to_page(this->page());
    display_page_changed({});
    return true;
}

Optional<NavigationToRetry> ViewImplementation::navigation_to_retry_for(CanonicalNavigation const& navigation) const
{
    auto retry = navigation.retry;
    if (retry.has_value() && m_browser_ui_load.has_value() && m_browser_ui_load->navigation_id == navigation.navigation_id)
        retry->show_pending_url = m_browser_ui_load->show_pending_url;
    return retry;
}

void ViewImplementation::retry_navigation(NavigationToRetry retry, Web::Bindings::NavigationHistoryBehavior history_handling)
{
    retry.descriptor.history_handling = history_handling;
    load(move(retry.descriptor), move(retry.initiator), retry.show_pending_url);
}

bool ViewImplementation::ensure_page_to_load_in()
{
    end_extension_discard();
    auto has_page = ensure_open_page();
    m_crash_count = 0;
    return has_page;
}

bool ViewImplementation::ensure_open_page()
{
    handle_lost_web_content_process();
    // A history traversal can have nowhere to go. Reuse the stand-in until a
    // document actually becomes active, so selecting the tab can still load it.
    return page().is_open() || (has_lost_stand_in_page() && create_page_for_lost_document());
}

// Unlike a navigation that the user or a tool asks for, this doesn't make up for earlier crashes.
bool ViewImplementation::prepare_for_navigation_by_another_page(Web::HTML::PreparedNavigationDescriptor const& navigation, WebContentPage::NavigationInitiator const& initiator)
{
    // As in load(), such a navigation only fails, and the view stays as it is.
    if (!WebContentPage::may_navigate_to(initiator, navigation.url) || Web::HTML::is_url_too_long_to_navigate_to(navigation.url))
        return true;
    if (!ensure_open_page())
        return false;
    if (navigation.url.scheme() != "javascript"sv)
        prepare_for_navigation_after_crash(navigation, initiator, ShowPendingURL::No);
    return true;
}

bool ViewImplementation::prepare_for_navigation()
{
    if (!ensure_page_to_load_in())
        return false;
    if (m_crash_state.has_value()) {
        m_crash_state->navigation_to_retry.clear();
        m_crash_state->recovery_started = true;
    }
    return true;
}

void ViewImplementation::prepare_for_navigation_after_crash(Web::HTML::PreparedNavigationDescriptor const& navigation, WebContentPage::NavigationInitiator const& initiator, ShowPendingURL show_pending_url)
{
    if (!m_crash_state.has_value())
        return;

    m_crash_state->navigation_to_retry = NavigationToRetry { prepare_navigation_to_retry(navigation), initiator, show_pending_url };
    m_crash_state->recovery_started = true;
}

void ViewImplementation::set_crash_state(Optional<CrashState> state)
{
    auto active = state.has_value();
    m_crash_state = move(state);
    notify_content_blocking_changed();
    did_change_state();
    if (on_crash_overlay_state_change)
        on_crash_overlay_state_change(active);
}

// The report is written once the process has exited, which can be after this view was told the process was lost.
void ViewImplementation::did_save_crash_report(ByteString report_name)
{
    if (!m_crash_state.has_value())
        return;
    m_crash_state->report_name = move(report_name);

    // It stays on this computer unless the user chooses to include it, and a private window leaves no trace of it.
    if (auto website = crash_report_website(); website.has_value() && is_private() == IsPrivate::No) {
        if (auto result = CrashReportStore::the().save_website(m_crash_state->report_name, *website); result.is_error())
            warnln("Could not save the website of a crash report: {}", result.error());
        CrashReportOutbox::the().reports_changed();
    }

    if (on_crash_report_saved)
        on_crash_report_saved();
}

String ViewImplementation::crash_overlay_failed_url() const
{
    return m_crash_state.has_value() ? m_crash_state->failed_url.serialize() : url().serialize();
}

Optional<ByteString> ViewImplementation::crash_report_name() const
{
    if (!m_crash_state.has_value() || m_crash_state->report_name.is_empty())
        return {};
    return m_crash_state->report_name;
}

// The crash screen offers the failed URL for the user to include in the report; nothing is sent unless they do.
Optional<String> ViewImplementation::crash_report_website() const
{
    if (!m_crash_state.has_value())
        return {};
    return CrashReportReview::website_from_url(m_crash_state->failed_url);
}

String ViewImplementation::current_host_for_settings() const
{
    return host_for_settings(url());
}

void ViewImplementation::languages_changed()
{
    auto const& languages = Application::settings().languages();
    traversable().for_each_hosting_page([&](WebContentPage& page) {
        page.async_set_preferred_languages(languages);
    });
}

void ViewImplementation::content_settings_changed()
{
    if (Application::settings().zoom_for_host(current_host_for_settings(), m_is_private) != m_zoom_level_of_host)
        apply_zoom_for_current_host();
    did_change_state();

    // A discarded tab keeps a closed display page. Its replacement will get the current settings on creation.
    if (page().is_open())
        send_force_dark(page());
    traversable().for_each_pending_host(send_force_dark);
    send_force_dark_to_embedded_pages();
}

// A page embedding out-of-process iframes of the tab has no local traversable to resolve force-dark for, so it takes the
// tab's own: what applies to the host of the tab's top-level document.
void ViewImplementation::send_force_dark_to_embedded_page(WebContentPage& page) const
{
    page.async_set_force_dark_for_local_roots(Application::settings().force_dark_for_host(current_host_for_settings(), m_is_private));
}

void ViewImplementation::send_force_dark_to_embedded_pages() const
{
    traversable().for_each_hosting_page([&](WebContentPage& page) {
        if (&page != &this->page())
            send_force_dark_to_embedded_page(page);
    });
}

void ViewImplementation::browsing_behavior_changed()
{
    traversable().for_each_hosting_page(send_browsing_behavior);
}

void ViewImplementation::autoplay_settings_changed()
{
    traversable().for_each_hosting_page(send_autoplay_settings);
}

void ViewImplementation::permission_settings_changed(Web::Permissions::PermissionName name)
{
    if (name == Web::Permissions::PermissionName::Geolocation)
        geolocation_settings_changed();
}

void ViewImplementation::global_privacy_control_changed()
{
    traversable().for_each_hosting_page(send_global_privacy_control);
}

void ViewImplementation::network_prediction_changed()
{
    traversable().for_each_hosting_page(send_network_prediction_enabled);
}

void ViewImplementation::config_variable_changed(ConfigVariableID id)
{
    if (id != ConfigVariableID::OfferToTrustSelfSignedCertificates && id != ConfigVariableID::OfferToTrustInvalidCertificates)
        return;
    traversable().for_each_hosting_page(send_offers_to_trust_certificates);
    auto const& entry = traversable().session_history().current_entry();
    if (entry.url.scheme() == "https"sv && traversable().active_document().creation_url() == URL::about_error())
        m_error_document_to_retry_after_certificate_settings_change = entry.document_state->id;
}

Vector<SitePermissionRow> ViewImplementation::site_permission_rows() const
{
    auto origin = permission_origin();
    auto const& manager = *session().permission_manager;

    Vector<SitePermissionRow> rows;
    for (auto name : Web::Permissions::PERMISSION_NAMES) {
        auto decision = manager.site_permission(name, origin).decision;
        rows.append({
            .name = name,
            .decision = decision,
            .one_time_grant_is_live = decision == PermissionDecision::AllowOnce,
            .requested_by_page = m_permissions_requested_by_page.contains_slow(name),
        });
    }
    return rows;
}

void ViewImplementation::set_site_permission(URL::Origin const& origin, Web::Permissions::PermissionName name, Optional<PermissionDecision> decision)
{
    session().permission_manager->set_decision(name, origin, decision);
}

void ViewImplementation::reset_site_permissions(URL::Origin const& origin)
{
    session().permission_manager->reset_origin(origin);
}

void ViewImplementation::did_request_permission(Badge<WebContentPage>, Web::Permissions::PermissionName name)
{
    if (!m_permissions_requested_by_page.contains_slow(name))
        m_permissions_requested_by_page.append(name);
}

// The system's answers for the devices a test sets. The system itself answers for the others.
class CaptureAuthorizerForTesting final : public CaptureAuthorizer {
public:
    void set(CaptureDevice device, CaptureAuthorization authorization, CaptureAuthorization answer, bool held)
    {
        m_devices.set(device, { .authorization = authorization, .answer = answer, .held = held });
    }

    u64 requests(CaptureDevice device) const
    {
        auto answering = m_devices.get(device);
        return answering.has_value() ? answering->requests : 0;
    }

    void release(CaptureDevice device)
    {
        auto answering = m_devices.get(device);
        if (!answering.has_value())
            return;
        answering->held = false;
        auto waiting = exchange(answering->waiting, {});
        if (waiting.is_empty())
            return;
        auto authorization = answer(*answering);
        for (auto& on_complete : waiting)
            on_complete(authorization);
    }

    virtual CaptureAuthorization authorization(CaptureDevice device) const override
    {
        if (auto answering = m_devices.get(device); answering.has_value())
            return answering->authorization;
        return Application::the().capture_authorizer().authorization(device);
    }

    virtual void request_authorization(CaptureDevice device, Function<void(CaptureAuthorization)> on_complete) override
    {
        auto answering = m_devices.get(device);
        if (!answering.has_value()) {
            Application::the().capture_authorizer().request_authorization(device, move(on_complete));
            return;
        }

        ++answering->requests;
        if (answering->held) {
            answering->waiting.append(move(on_complete));
            return;
        }
        on_complete(answer(*answering));
    }

    virtual void open_system_settings(CaptureDevice) override { }

private:
    struct AnsweringDevice {
        CaptureAuthorization authorization;
        CaptureAuthorization answer;
        bool held { false };
        u64 requests { 0 };
        Vector<Function<void(CaptureAuthorization)>> waiting {};
    };

    static CaptureAuthorization answer(AnsweringDevice& device)
    {
        device.authorization = device.answer;
        return device.authorization;
    }

    HashMap<CaptureDevice, AnsweringDevice> m_devices;
};

CaptureAuthorizer& ViewImplementation::capture_authorizer() const
{
    if (m_capture_authorizer_for_testing)
        return *m_capture_authorizer_for_testing;
    return Application::the().capture_authorizer();
}

CaptureAuthorization ViewImplementation::capture_authorization(CaptureDevice device) const
{
    return capture_authorizer().authorization(device);
}

void ViewImplementation::ensure_capture_authorization(CaptureDevice device, Function<void(bool authorized)> on_complete)
{
    // The notice is about the site that asked, which the tab may have left by the time the system answers.
    auto settle = [weak_this = make_weak_ptr(), device, requesting_origin = permission_origin(), on_complete = move(on_complete)](CaptureAuthorization authorization) {
        auto authorized = authorization == CaptureAuthorization::Authorized;
        if (auto* view = weak_this.ptr(); view && !authorized && view->permission_origin().is_same_origin(requesting_origin))
            view->show_capture_denied_notice(device);
        on_complete(authorized);
    };

    auto authorization = capture_authorization(device);
    if (authorization != CaptureAuthorization::NotDetermined) {
        settle(authorization);
        return;
    }
    capture_authorizer().request_authorization(device, move(settle));
}

bool ViewImplementation::has_shown_capture_denied_notice(CaptureDevice device, URL::Origin const& top_level_origin) const
{
    auto sites = m_sites_shown_capture_denied_notice.get(device);
    return sites.has_value() && sites->find_first_index_if([&](auto const& site) { return site.is_same_origin(top_level_origin); }).has_value();
}

void ViewImplementation::show_capture_denied_notice(CaptureDevice device)
{
    // Once the user has seen the notice, the site can't bring it back in this tab, however often it asks. The notice
    // goes through the prompts, so requests made while it waits to come up share it.
    auto top_level_origin = permission_origin();
    if (has_shown_capture_denied_notice(device, top_level_origin))
        return;

    auto is_file = top_level_origin.is_opaque() && url().scheme() == "file"sv;
    PermissionPromptRequest request { permission_name_of(device), move(top_level_origin), is_file, false, PermissionPromptKind::SystemDeniedNotice };
    request_permission_prompt(move(request), [](Web::Permissions::PromptOutcome) { });
}

void ViewImplementation::did_choose_permission_prompt_device(PermissionPromptRequest const& request, ByteString const& device_id)
{
    // The UI is held to what it was offered: a prompt that is still up, and a device that was on it.
    auto pending = m_pending_permission_prompts.find_if([&](auto const& candidate) { return candidate.request.is_same_request_as(request); });
    if (pending == m_pending_permission_prompts.end())
        return;
    if (!any_of(pending->request.devices, [&](auto const& device) { return device.id == device_id; }))
        return;
    if (pending->request.name == Web::Permissions::PermissionName::Camera)
        WebContentClient::set_preferred_camera(device_id);
}

void ViewImplementation::did_show_permission_prompt(PermissionPromptRequest const& request)
{
    // A prompt that comes up again, once its hidden tab is shown, is still the one prompt.
    auto pending = m_pending_permission_prompts.find_if([&](auto const& candidate) { return candidate.request.is_same_request_as(request); });
    if (pending == m_pending_permission_prompts.end() || exchange(pending->shown, true))
        return;
    auto device = capture_device_of(request.name);
    if (request.kind != PermissionPromptKind::SystemDeniedNotice || !device.has_value())
        return;

    ++m_capture_denied_notices_shown.ensure(*device);
    if (!has_shown_capture_denied_notice(*device, request.top_level_origin))
        m_sites_shown_capture_denied_notice.ensure(*device).append(request.top_level_origin);
}

void ViewImplementation::set_capture_authorization_for_testing(CaptureDevice device, CaptureAuthorization authorization, CaptureAuthorization answer, bool held)
{
    if (!m_capture_authorizer_for_testing)
        m_capture_authorizer_for_testing = make<CaptureAuthorizerForTesting>();
    m_capture_authorizer_for_testing->set(device, authorization, answer, held);
}

void ViewImplementation::release_system_capture_answer_for_testing(CaptureDevice device)
{
    if (m_capture_authorizer_for_testing)
        m_capture_authorizer_for_testing->release(device);
}

u64 ViewImplementation::system_capture_requests_for_testing(CaptureDevice device) const
{
    return m_capture_authorizer_for_testing ? m_capture_authorizer_for_testing->requests(device) : 0;
}

void ViewImplementation::update_location_in_use()
{
    auto in_use = !m_geolocation_requests.is_empty() || !m_geolocation_watch_ids.is_empty();
    m_tab_indicators.set_active(TabIndicator::UsingLocation, in_use, MonotonicTime::now());
    did_change_activity();
}

void ViewImplementation::revoke_geolocation_without_permission()
{
    using ErrorCode = Web::Geolocation::GeolocationPositionErrorCode;

    m_geolocation_request_documents.remove_all_matching([&](auto const& key, auto const&) {
        return !m_geolocation_requests.contains(key) && !m_geolocation_watch_ids.contains(key);
    });

    Vector<GeolocationRequestKey> revoked;
    for (auto const& it : m_geolocation_request_documents) {
        if (!it.key.page->document_may_use(it.value, Web::Permissions::PermissionName::Geolocation))
            revoked.append(it.key);
    }

    for (auto const& key : revoked) {
        m_geolocation_request_documents.remove(key);
        if (auto request = m_geolocation_requests.take(key); request.has_value()) {
            Application::the().cancel_geolocation_position_request(request->provider_id);
            request->reply({}, to_underlying(ErrorCode::PermissionDenied));
        }
        if (auto provider_watch_id = m_geolocation_watch_ids.take(key); provider_watch_id.has_value()) {
            Application::the().stop_watching_geolocation_position(*provider_watch_id);
            key.page->async_geolocation_position_response(key.request_id, {}, to_underlying(ErrorCode::PermissionDenied));
        }
    }
    update_location_in_use();
}

void ViewImplementation::geolocation_settings_changed()
{
    using ErrorCode = Web::Geolocation::GeolocationPositionErrorCode;

    if (Application::web_content_options().is_test_mode != IsTestMode::Yes && !Application::the().sites_can_ask_for_location()) {
        auto geolocation_requests = move(m_geolocation_requests);
        for (auto const& request : geolocation_requests) {
            Application::the().cancel_geolocation_position_request(request.value.provider_id);
            request.value.reply({}, to_underlying(ErrorCode::PermissionDenied));
        }

        auto geolocation_watch_ids = move(m_geolocation_watch_ids);
        for (auto const& watch : geolocation_watch_ids) {
            Application::the().stop_watching_geolocation_position(watch.value);
            watch.key.page->async_geolocation_position_response(watch.key.request_id, {}, to_underlying(ErrorCode::PermissionDenied));
        }
        m_geolocation_request_documents.clear();
    }

    send_geolocation_emulated_position(page());
    traversable().for_each_hosting_page([&](WebContentPage& page) {
        if (&page != &this->page())
            send_geolocation_emulated_position(page);
    });
    update_location_in_use();
}

void ViewImplementation::send_geolocation_emulated_position(WebContentPage& page)
{
    using ErrorCode = Web::Geolocation::GeolocationPositionErrorCode;

    if (Application::web_content_options().is_test_mode == IsTestMode::Yes)
        page.async_set_geolocation_emulated_position({ 37.7647658, -122.4345892, 100.0, 0.0, 0.0, 0.0, 0.0 }, {});
    else if (Application::the().sites_can_ask_for_location())
        page.async_set_geolocation_emulated_position({}, {});
    else
        page.async_set_geolocation_emulated_position({}, to_underlying(ErrorCode::PermissionDenied));
}

static ErrorOr<void> write_screenshot_to_path(ReadonlyBytes encoded, LexicalPath const& path)
{
    auto dump_file = TRY(Core::File::open(path.string(), Core::File::OpenMode::Write));
    TRY(dump_file->write_until_depleted(encoded));

    return {};
}

static NonnullRefPtr<Core::Promise<LexicalPath>> write_screenshot(Gfx::Bitmap const* bitmap)
{
    if (!bitmap)
        return Core::Promise<LexicalPath>::rejected(Error::from_string_literal("Failed to take a screenshot"));

    // NB: The bitmap may be gone, or show something else, by the time a path is chosen.
    auto encoded = Gfx::PNGWriter::encode(*bitmap);
    if (encoded.is_error())
        return Core::Promise<LexicalPath>::rejected(encoded.release_error());

    auto destination = [] {
        if (auto const& screenshot_path = Application::browser_options().screenshot_path; screenshot_path.has_value())
            return Core::Promise<LexicalPath>::resolved(LexicalPath { *screenshot_path });

        auto file = AK::UnixDateTime::now().to_byte_string("screenshot-%Y-%m-%d-%H-%M-%S.png"sv);
        return Application::the().path_for_downloaded_file(file);
    }();

    auto promise = Core::Promise<LexicalPath>::construct();
    destination
        ->when_resolved([promise, encoded = encoded.release_value()](auto const& path) {
            if (auto result = write_screenshot_to_path(encoded, path); result.is_error())
                promise->reject(result.release_error());
            else
                promise->resolve(path);
        })
        .when_rejected([promise](auto& error) {
            promise->reject(move(error));
        });
    return promise;
}

static void report_saved_screenshot(Core::Promise<LexicalPath>& screenshot)
{
    screenshot
        .when_resolved([](auto const& path) {
            Application::the().display_download_confirmation_dialog("Screenshot"sv, path);
        })
        .when_rejected([](auto const& error) {
            if (error.is_errno() && error.code() == ECANCELED)
                return;

            auto error_message = MUST(String::formatted("{}", error));
            Application::the().display_error_dialog(error_message);
        });
}

NonnullRefPtr<Core::Promise<LexicalPath>> ViewImplementation::take_screenshot(ScreenshotType type)
{
    if (m_pending_screenshot) {
        // For simplicity, only allow taking one screenshot at a time for now. Revisit if we need
        // to allow spamming screenshot requests for some reason.
        return Core::Promise<LexicalPath>::rejected(Error::from_string_literal("A screenshot request is already in progress"));
    }

    switch (type) {
    case ScreenshotType::Visible: {
        RefPtr<Gfx::Bitmap> visible_bitmap;
        if (auto frame = m_backing_stores->displayed_frame(); frame.has_value() && frame->shared_image_buffer)
            visible_bitmap = frame->shared_image_buffer->bitmap_if_present();
        if (visible_bitmap)
            return write_screenshot(visible_bitmap.ptr());

        // GPU-shared backing stores have no CPU-visible pixels, so ask WebContent to paint a screenshot for us.
        break;
    }

    case ScreenshotType::Full:
        break;
    }

    if (!page().is_open())
        return Core::Promise<LexicalPath>::rejected(Error::from_string_literal("The page has no process to paint a screenshot"));

    auto promise = Core::Promise<LexicalPath>::construct();
    m_pending_screenshot = promise;
    page().async_take_document_screenshot(request_screenshot_of_page(), type == ScreenshotType::Visible);
    return promise;
}

void ViewImplementation::take_and_save_screenshot(ScreenshotType type)
{
    report_saved_screenshot(*take_screenshot(type));
}

// A screenshot the UI took itself, such as of the part of the page the user selected.
void ViewImplementation::save_screenshot(Gfx::Bitmap const& bitmap)
{
    report_saved_screenshot(*write_screenshot(&bitmap));
}

NonnullRefPtr<Core::Promise<LexicalPath>> ViewImplementation::take_dom_node_screenshot(Web::UniqueNodeID node_id)
{
    auto promise = Core::Promise<LexicalPath>::construct();

    if (m_pending_screenshot) {
        // For simplicity, only allow taking one screenshot at a time for now. Revisit if we need
        // to allow spamming screenshot requests for some reason.
        promise->reject(Error::from_string_literal("A screenshot request is already in progress"));
        return promise;
    }

    if (!page().is_open()) {
        promise->reject(Error::from_string_literal("The page has no process to paint a screenshot"));
        return promise;
    }

    m_pending_screenshot = promise;
    page().async_take_dom_node_screenshot(request_screenshot_of_page(), node_id);

    return promise;
}

Compositing::ScreenshotRequestId ViewImplementation::request_screenshot_of_page()
{
    auto request_id = Application::the().request_screenshot(page(), [weak_this = make_weak_ptr()](Optional<Gfx::ShareableBitmap> screenshot) {
        if (!weak_this)
            return;
        weak_this->m_pending_screenshot_request_id.clear();
        weak_this->did_receive_screenshot({}, screenshot.value_or({}));
    });
    m_pending_screenshot_request_id = request_id;
    return request_id;
}

void ViewImplementation::did_receive_screenshot(Badge<ViewImplementation>, Gfx::ShareableBitmap const& screenshot)
{
    if (!m_pending_screenshot)
        return;

    write_screenshot(screenshot.bitmap())
        ->when_resolved([pending_screenshot = m_pending_screenshot](auto const& path) {
            pending_screenshot->resolve(path);
        })
        .when_rejected([pending_screenshot = m_pending_screenshot](auto& error) {
            pending_screenshot->reject(move(error));
        });

    m_pending_screenshot = nullptr;
}

NonnullRefPtr<Core::Promise<String>> ViewImplementation::request_internal_page_info(PageInfoType type)
{
    auto promise = Core::Promise<String>::construct();
    page().async_request_internal_page_info(type, m_page_requests.track([promise](IPC::ReplyOr<Optional<IPC::BufferCopiedOnReceipt>> reply) {
        if (reply.is_error()) {
            promise->reject(IPC::error_from_reply_error(reply.error()));
            return;
        }
        auto const& info = reply.value();
        if (!info.has_value())
            promise->resolve("(no page)"_string);
        else if (!info->is_valid())
            promise->reject(Error::from_string_literal("Unable to copy the page info"));
        else
            promise->resolve(String::from_utf8_with_replacement_character(StringView { info->bytes() }));
    }));
    return promise;
}

ErrorOr<LexicalPath> ViewImplementation::dump_gc_graph()
{
    auto promise = request_internal_page_info(PageInfoType::GCGraph);
    auto gc_graph_json = TRY(promise->await());

    // Write as a .js file so gc-heap-explorer.html can load it via <script> tag (avoiding CORS issues with file:// URLs)
    auto prefix = TRY(AK::UnixDateTime::now().to_string("gc-graph-%Y-%m-%d-%H-%M-%S-"sv));
    auto dump = TRY(Core::File::create_temporary(Core::StandardPaths::tempfile_directory(), prefix, ".js"sv, Core::File::OpenMode::Write));
    TRY(dump.file->write_until_depleted("var GC_GRAPH_DUMP = "sv.bytes()));
    TRY(dump.file->write_until_depleted(gc_graph_json.bytes()));
    TRY(dump.file->write_until_depleted(";\n"sv.bytes()));

    return LexicalPath { move(dump.path) };
}

void ViewImplementation::send_context_menu_request(ContextMenuRequest request, Gfx::IntPoint content_position, Optional<String> const& selected_text, Optional<Web::PageId> selection_page)
{
    request.widget_position = to_widget_position(content_position);
    request.can_inspect_element = can_inspect_element();
    request.is_inspected_by_another_program = Application::the().is_inspected_by_another_program(m_view_id);

    request.id = m_context_menu_request_id;
    if (m_pending_context_menu) {
        if (m_pending_context_menu->link.has_value())
            request.link_url = m_pending_context_menu->link->navigation.descriptor.url;
        if (m_pending_context_menu->resource.has_value())
            request.resource_url = m_pending_context_menu->resource->navigation.descriptor.url;
    }

    request.extension_menus = ExtensionMenus::menus_for(*this, request, selected_text, selection_page);
    did_request_context_menu(move(request));
}

void ViewImplementation::inspect_context_menu_element()
{
    if (m_inspect_element_hit_test_pending)
        m_inspect_element_activated_before_hit_test = true;
    else if (m_inspect_element_node_id.has_value())
        request_inspecting_element(*m_inspect_element_node_id);
}

bool ViewImplementation::can_inspect_element() const
{
    // NB: The browser has developer tools for its tabs, which it opens once the user chose an element.
    return m_on_inspect_element_request || !m_owner_view_id.has_value();
}

void ViewImplementation::request_inspecting_element(Web::UniqueNodeID node_id)
{
    if (m_on_inspect_element_request)
        m_on_inspect_element_request(node_id);
    else
        m_element_to_inspect_with_next_client = node_id;
}

void ViewImplementation::forget_inspected_element()
{
    m_inspect_element_node_id.clear();
    m_element_to_inspect_with_next_client.clear();
    m_inspect_element_activated_before_hit_test = false;
    m_inspect_element_hit_test_pending = false;
    ++m_inspect_element_generation;
}

void ViewImplementation::listen_for_inspect_element_requests(DevTools::DevToolsDelegate::OnInspectElementRequest on_request)
{
    m_on_inspect_element_request = move(on_request);

    // The user may have chosen an element in order to open the tools. They hear of it once they know of the page, which
    // is after this returns.
    Core::deferred_invoke([weak_this = make_weak_ptr()] {
        if (!weak_this || !weak_this->m_on_inspect_element_request)
            return;
        if (auto node_id = exchange(weak_this->m_element_to_inspect_with_next_client, {}); node_id.has_value())
            weak_this->request_inspecting_element(*node_id);
    });
}

void ViewImplementation::stop_listening_for_inspect_element_requests()
{
    m_on_inspect_element_request = nullptr;
}

void ViewImplementation::replace_context_menu_misspelling(Utf16String const& replacement)
{
    if (m_spelling_context_menu_page && m_spelling_context_menu_page->is_open())
        m_spelling_context_menu_page->async_replace_context_menu_misspelling(replacement);
}

void ViewImplementation::copy_context_menu_image()
{
    if (m_image_context_menu_page && m_image_context_menu_page->is_open())
        m_image_context_menu_page->async_copy_context_menu_image();
}

void ViewImplementation::do_context_menu_navigation_action(u64 context_menu_id, ContextMenuNavigationTarget target, ContextMenuNavigationAction action)
{
    // NB: A later menu may have replaced the one that offered the action.
    if (!m_pending_context_menu || m_pending_context_menu->id != context_menu_id)
        return;

    // NB: A navigation's ID names one navigation, so a menu's navigations are used for one action.
    auto menu = m_pending_context_menu.release_nonnull();
    auto& link = menu->link;
    auto& resource = menu->resource;
    if (target == ContextMenuNavigationTarget::Link ? !link.has_value() : !resource.has_value())
        return;
    auto& navigation = target == ContextMenuNavigationTarget::Link ? link->navigation : resource->navigation;

    switch (action) {
    case ContextMenuNavigationAction::Open:
        load(move(navigation));
        break;
    case ContextMenuNavigationAction::OpenInNewTab:
        open_navigation_in_new_tab(move(navigation), Web::HTML::ActivateTab::No);
        break;
    case ContextMenuNavigationAction::OpenInNewWindow:
        if (is_private() == IsPrivate::No)
            open_navigation_in_new_window(move(navigation), IsPrivate::No);
        break;
    case ContextMenuNavigationAction::OpenInPrivateWindow:
        // NB: A private window's navigation keeps the page as its initiator, but sends no referrer.
        navigation.descriptor.referrer_policy = Web::ReferrerPolicy::ReferrerPolicy::NoReferrer;
        open_navigation_in_new_window(move(navigation), IsPrivate::Yes);
        break;
    case ContextMenuNavigationAction::Download:
    case ContextMenuNavigationAction::SaveAs: {
        auto prompt_for_path = action == ContextMenuNavigationAction::SaveAs ? PromptForPath::Yes : PromptForPath::No;
        if (target == ContextMenuNavigationTarget::Link)
            download_hyperlink(move(link->navigation), move(link->download_filename), prompt_for_path);
        else
            save_resource(move(resource->navigation), resource->destination, resource->request_settings, resource->image_mime_type, prompt_for_path);
        break;
    }
    }
}

void ViewImplementation::do_context_menu_media_action(Web::MediaContextMenuAction action)
{
    if (m_media_context_menu_page && m_media_context_menu_page->is_open())
        m_media_context_menu_page->async_run_media_context_menu_action(action);
}

void ViewImplementation::set_context_menu_media_playback_rate(double playback_rate)
{
    if (m_media_context_menu_page && m_media_context_menu_page->is_open())
        m_media_context_menu_page->async_set_media_context_menu_playback_rate(playback_rate);
}

void ViewImplementation::request_context_menu_dictionary_lookup(Function<void(Optional<DictionaryLookup> const&)> on_complete)
{
    if (!on_request_dictionary_lookup) {
        Optional<DictionaryLookup> lookup;
        on_complete(lookup);
        return;
    }

    request_dictionary_lookup({})->when_resolved([on_complete = move(on_complete)](auto& lookup) mutable {
        on_complete(lookup);
    });
}

SpellChecker::DocumentTag ViewImplementation::spell_document_tag()
{
    auto* spell_checker = Application::the().spell_checker();
    VERIFY(spell_checker);
    if (!m_spell_document_tag.has_value())
        m_spell_document_tag = spell_checker->create_document_tag();
    return *m_spell_document_tag;
}

void ViewImplementation::did_request_spell_check(Badge<WebContentPage>, Utf16String text, IPC::Reply<Vector<Web::SpellingError>> reply)
{
    auto* spell_checker = Application::the().spell_checker();
    if (!spell_checker)
        return;
    spell_checker->check(spell_document_tag(), text, move(reply));
}

void ViewImplementation::did_request_writing_suggestion(Badge<WebContentPage>, Utf16String text, u32 caret_offset, IPC::Reply<Optional<Web::WritingSuggestion>> reply)
{
    auto* spell_checker = Application::the().spell_checker();
    if (!spell_checker)
        return;
    spell_checker->suggest(spell_document_tag(), text, caret_offset, move(reply));
}

void ViewImplementation::did_request_text_replacement(Badge<WebContentPage>, Utf16String text, IPC::Reply<Optional<Web::TextReplacement>> reply)
{
    // Tests type through the page itself, which this view never sees.
    auto is_test = Application::browser_options().headless_mode == HeadlessMode::Test;
    if (!is_test && m_text_replacement_requests_allowed == 0)
        return;
    if (!is_test)
        --m_text_replacement_requests_allowed;

    auto* spell_checker = Application::the().spell_checker();
    if (!spell_checker)
        return;
    spell_checker->find_text_replacement(spell_document_tag(), text, move(reply));
}

// Forgets what the user told the spellchecker to ignore or learn in this tab.
void ViewImplementation::reset_spell_checking()
{
    if (auto* spell_checker = Application::the().spell_checker(); spell_checker && m_spell_document_tag.has_value())
        spell_checker->close_document_tag(*m_spell_document_tag);
    m_spell_document_tag.clear();
    if (m_top_level_traversable) {
        traversable().for_each_hosting_page([](WebContentPage& page) {
            if (page.is_open())
                page.async_forget_accepted_spelling_words();
        });
    }
}

void ViewImplementation::update_context_menu_misspelling(Optional<Utf16String> misspelled_word, Function<void()> on_complete)
{
    auto* spell_checker = Application::the().spell_checker();
    m_context_menu_misspelled_word = spell_checker ? move(misspelled_word) : OptionalNone {};
    m_spelling_guesses.clear();
    if (!m_context_menu_misspelled_word.has_value()) {
        on_complete();
        return;
    }

    auto request_id = m_context_menu_request_id;
    spell_checker->guesses(spell_document_tag(), *m_context_menu_misspelled_word, [weak_this = make_weak_ptr(), request_id, on_complete = move(on_complete)](Vector<Utf16String> guesses) {
        if (!weak_this || request_id != weak_this->m_context_menu_request_id)
            return;
        if (guesses.size() > MAX_SPELLING_GUESSES)
            guesses.shrink(MAX_SPELLING_GUESSES);
        weak_this->m_spelling_guesses = move(guesses);
        on_complete();
    });
}

void ViewImplementation::ignore_misspelling(Utf16String const& word)
{
    auto* spell_checker = Application::the().spell_checker();
    if (!spell_checker)
        return;
    spell_checker->ignore(spell_document_tag(), word);
    // An ignored word holds for this tab, so every page of the tab drops its markers for it.
    traversable().for_each_hosting_page([&](WebContentPage& page) {
        page.async_accept_spelling_word(word);
    });
}

void ViewImplementation::learn_misspelling(Utf16String const& word)
{
    auto* spell_checker = Application::the().spell_checker();
    if (!spell_checker)
        return;
    spell_checker->learn(spell_document_tag(), word);
    // A learned word goes in the user's dictionary for every app, so every page of every tab drops its markers for it.
    // A spellchecker that learns for this tab's tag alone gets the word dropped from this tab alone.
    if (!spell_checker->learns_for_every_tag()) {
        traversable().for_each_hosting_page([&](WebContentPage& page) {
            page.async_accept_spelling_word(word);
        });
        return;
    }
    for_each_view([&](ViewImplementation& view) {
        if (view.m_top_level_traversable) {
            view.traversable().for_each_hosting_page([&](WebContentPage& page) {
                page.async_accept_spelling_word(word);
            });
        }
        return IterationDecision::Continue;
    });
}

void ViewImplementation::activate_spelling_menu_action_for_testing(Badge<WebContentPage>, WebContentPage& requesting_page, Web::SpellingMenuActionForTesting action, u32 guess_index)
{
    // NB: This describes the spelling items a context menu offers, as the application shows them.
    StringBuilder description;
    if (m_context_menu_misspelled_word.has_value()) {
        for (auto const& guess : m_spelling_guesses) {
            if (!description.is_empty())
                description.append(" | "sv);
            description.append(guess);
        }
        if (m_spelling_guesses.is_empty())
            description.append("No Guesses Found"sv);
        description.append(" | Ignore Spelling | Learn Spelling"sv);
    } else {
        description.append("(no spelling items)"sv);
    }

    switch (action) {
    case Web::SpellingMenuActionForTesting::None:
        break;
    case Web::SpellingMenuActionForTesting::Guess:
        if (m_context_menu_misspelled_word.has_value() && guess_index < m_spelling_guesses.size())
            replace_context_menu_misspelling(m_spelling_guesses[guess_index]);
        break;
    case Web::SpellingMenuActionForTesting::IgnoreSpelling:
        if (m_context_menu_misspelled_word.has_value())
            ignore_misspelling(*m_context_menu_misspelled_word);
        break;
    case Web::SpellingMenuActionForTesting::LearnSpelling:
        if (m_context_menu_misspelled_word.has_value())
            learn_misspelling(*m_context_menu_misspelled_word);
        break;
    }
    // The page gets this after whatever the action sent it, on the same connection.
    requesting_page.async_did_complete_spelling_menu_action_for_testing(MUST(description.to_string()));
}

void ViewImplementation::request_text_fragment_url(Optional<u64> generation_id)
{
    // The link can arrive before the menu, so clear the link of the previous menu first.
    did_make_link_to_highlight({});
    if (!generation_id.has_value())
        return;

    page().async_generate_text_fragment_url(*generation_id, m_page_requests.track([this, menu = m_context_menu_request_id](IPC::ReplyOr<Optional<URL::URL>> reply) {
        if (menu == m_context_menu_request_id && !reply.is_error())
            did_make_link_to_highlight(reply.release_value());
    }));
}

void ViewImplementation::prepare_inspect_element(Gfx::IntPoint content_position)
{
    forget_inspected_element();
    m_inspect_element_hit_test_pending = can_inspect_element();
    if (!m_inspect_element_hit_test_pending)
        return;

    page().async_get_node_id_at_position({ content_position.x(), content_position.y() }, m_page_requests.track([this, generation = m_inspect_element_generation](IPC::ReplyOr<Web::UniqueNodeID> node_id) {
        if (generation != m_inspect_element_generation)
            return;
        m_inspect_element_hit_test_pending = false;
        if (node_id.value_or(0) != 0)
            m_inspect_element_node_id = node_id.value();

        // The user chose Inspect Element before the hit test came back.
        if (exchange(m_inspect_element_activated_before_hit_test, false) && m_inspect_element_node_id.has_value())
            request_inspecting_element(*m_inspect_element_node_id);
    }));
}

void ViewImplementation::did_request_page_context_menu(Badge<WebContentPage>, WebContentPage& requesting_page, Gfx::IntPoint content_position, Web::ContextMenuForInputEventsTarget for_input_events_target, Optional<Utf16String> misspelled_word, Optional<u64> text_fragment_generation_id)
{
    auto request_id = ++m_context_menu_request_id;
    request_text_fragment_url(text_fragment_generation_id);
    prepare_inspect_element(content_position);
    m_spelling_context_menu_page = requesting_page;

    m_pending_context_menu = nullptr;
    auto weak_this = make_weak_ptr();
    auto makes_link_to_highlight = text_fragment_generation_id.has_value();
    // NB: The menu lists the guesses for a misspelled word, so it waits for them.
    update_context_menu_misspelling(move(misspelled_word), [weak_this, request_id, content_position, for_input_events_target, makes_link_to_highlight] {
        if (!weak_this || request_id != weak_this->m_context_menu_request_id)
            return;
        // NB: The selected text that extensions see is from the page that the request for it went to, not the page that
        //     is focused when the answer arrives.
        auto lookup_page = weak_this->focused_navigable_host().id();
        weak_this->request_context_menu_dictionary_lookup([weak_this, request_id, content_position, for_input_events_target, makes_link_to_highlight, lookup_page](auto const& lookup) {
            if (!weak_this || request_id != weak_this->m_context_menu_request_id)
                return;

            auto open_menu = [weak_this, request_id, content_position, for_input_events_target, lookup, makes_link_to_highlight](bool has_selection, Optional<String> selected_text, Web::PageId selection_page) {
                if (!weak_this || request_id != weak_this->m_context_menu_request_id)
                    return;

                ContextMenuRequest request;
                request.kind = ContextMenuKind::Page;
                request.is_editable = for_input_events_target == Web::ContextMenuForInputEventsTarget::Yes;
                request.has_selection = has_selection;
                request.selected_text = selected_text;
                request.dictionary_lookup = lookup;
                if (lookup.has_value() && weak_this->on_request_dictionary_lookup)
                    request.dictionary_lookup_position = weak_this->to_widget_position(lookup->baseline_origin.value_or(content_position));
                else
                    request.dictionary_lookup.clear();
                request.misspelled_word = weak_this->m_context_menu_misspelled_word;
                request.spelling_guesses = weak_this->m_spelling_guesses;
                request.makes_link_to_highlight = makes_link_to_highlight;
                weak_this->send_context_menu_request(move(request), content_position, selected_text, selection_page);
            };

            if (lookup.has_value()) {
                open_menu(true, lookup->text, lookup_page);
                return;
            }

            auto selection_page = weak_this->focused_navigable_host().id();
            weak_this->selected_text()->when_resolved([open_menu = move(open_menu), selection_page](auto& selection) mutable {
                open_menu(!selection.is_empty(), selection_with_whitespace_collapsed(selection), selection_page);
            });
        });
    });
}

void ViewImplementation::did_request_link_context_menu(Badge<WebContentPage>, WebContentPage& requesting_page, Gfx::IntPoint content_position, WebContentPage::NavigationFromPage navigation, Optional<ByteString> download_filename, Utf16String const& selected_text, Optional<u64> text_fragment_generation_id)
{
    auto request_id = ++m_context_menu_request_id;
    request_text_fragment_url(text_fragment_generation_id);
    prepare_inspect_element(content_position);

    m_pending_context_menu = make<PendingContextMenu>();
    m_pending_context_menu->id = request_id;
    m_pending_context_menu->link = PendingContextMenu::Link { move(navigation), move(download_filename) };

    ContextMenuRequest request;
    request.kind = ContextMenuKind::Link;
    request.makes_link_to_highlight = text_fragment_generation_id.has_value();
    // The page that asked for the menu sends the text that is selected where the menu was asked for, if any.
    auto selection = selected_text.to_utf8();
    auto collapsed_selection = selection_with_whitespace_collapsed(selection);
    request.has_selection = !selection.is_empty();
    request.selected_text = collapsed_selection;
    send_context_menu_request(move(request), content_position, collapsed_selection, requesting_page.id());
}

static void choose_download_destination(BrowsingSession& session, ByteString const& suggested_filename, Function<void(WebContentPage::ChosenDownloadDestination)> on_chosen)
{
    Application::the().path_for_downloaded_file(suggested_filename)->when_resolved([weak_session = session.make_weak_ptr(), on_chosen = move(on_chosen)](auto const& path) {
        auto session = weak_session.strong_ref();
        if (!session || !session->may_start_download()) {
            Application::the().display_error_dialog("The download was canceled because the private browsing session ended."sv);
            return;
        }
        // NB: A file at a path the user chose was there when the user chose to replace it, as saving asks before replacing.
        auto may_replace_destination = FileSystem::exists(path.string())
            ? FileDownloader::MayReplaceDestination::Yes
            : FileDownloader::MayReplaceDestination::No;
        on_chosen({ path, may_replace_destination });
    });
}

// https://html.spec.whatwg.org/multipage/links.html#downloading-hyperlinks
// NB: The page ran steps 3 to 6 when it prepared the context menu's navigation.
void ViewImplementation::download_hyperlink(WebContentPage::NavigationFromPage navigation, Optional<ByteString> proposed_filename, PromptForPath prompt_for_path)
{
    if (!session().may_start_download())
        return;

    // 1. If subject cannot navigate, then return.
    // NB: The page checked this when it asked for the menu, and the UI process verified the navigation's source then.

    // 2. If subject's node document's active sandboxing flag set has the sandboxed downloads browsing context flag
    //    set, then return.
    if (has_flag(navigation.source.active_sandboxing_flag_set, Web::HTML::SandboxingFlagSet::SandboxedDownloads))
        return;

    // 7. If userInvolvement is not "browser UI":
    // NB: userInvolvement is "browser UI".

    // 8. Optionally, the user agent may return, if it believes doing so would safeguard the user from a potentially
    //    hostile download.

    // NB: The remaining steps fetch the hyperlink once the user has chosen where to save it.
    auto suggested_filename = Web::suggested_download_filename(navigation.descriptor.url, *HTTP::HeaderList::create(), proposed_filename, navigation.source.client_context->origin);
    auto fetch_and_save = [navigation = move(navigation), proposed_filename = move(proposed_filename)](Optional<WebContentPage::ChosenDownloadDestination> chosen_destination) mutable {
        auto& descriptor = navigation.descriptor;
        WebContentPage::fetch_hyperlink_download(move(navigation.source), *descriptor.source_snapshot_params.fetch_client, move(descriptor.url), move(proposed_filename), descriptor.referrer_policy, StartedInBrowserUI::Yes, move(chosen_destination));
    };

    if (prompt_for_path == PromptForPath::No)
        fetch_and_save({});
    else
        choose_download_destination(session(), suggested_filename, move(fetch_and_save));
}

// Saves an image or media with the request its element makes.
void ViewImplementation::save_resource(WebContentPage::NavigationFromPage navigation, Web::Fetch::Infrastructure::Request::Destination destination, Web::HTML::ResourceRequestSettings const& request_settings, Optional<String> const& image_mime_type, PromptForPath prompt_for_path)
{
    if (!navigation.source.allows_downloading() || !session().may_start_download())
        return;

    // https://html.spec.whatwg.org/multipage/images.html#update-the-image-data
    auto request = Web::HTML::create_potential_CORS_request(navigation.descriptor.url, destination, request_settings.cors_setting);

    // If element uses srcset or picture, set request's initiator to "imageset".
    if (request_settings.uses_srcset_or_picture)
        request->set_initiator(Web::Fetch::Infrastructure::Request::Initiator::ImageSet);

    // Set request's referrer policy to the current state of element's referrerpolicy attribute.
    request->set_referrer_policy(request_settings.referrer_policy);

    auto suggested_filename = Web::suggested_download_filename(navigation.descriptor.url, *HTTP::HeaderList::create(), {}, navigation.source.client_context->origin);
    if (image_mime_type.has_value())
        suggested_filename = image_filename_with_extension(move(suggested_filename), *image_mime_type);

    auto names_file_after_response = !image_mime_type.has_value();
    auto fetch_and_save = [navigation = move(navigation), request = move(request)](Optional<WebContentPage::ChosenDownloadDestination> chosen_destination) mutable {
        WebContentPage::fetch_download(move(navigation.source), *navigation.descriptor.source_snapshot_params.fetch_client, move(request), {}, StartedInBrowserUI::Yes, move(chosen_destination));
    };

    if (prompt_for_path == PromptForPath::Yes) {
        choose_download_destination(session(), suggested_filename, move(fetch_and_save));
    } else if (names_file_after_response) {
        fetch_and_save({});
    } else if (auto path = Application::the().default_path_for_downloaded_file(suggested_filename); !path.is_error()) {
        fetch_and_save(WebContentPage::ChosenDownloadDestination { path.release_value(), FileDownloader::MayReplaceDestination::No });
    }
}

void ViewImplementation::did_request_image_context_menu(Badge<WebContentPage>, WebContentPage& requesting_page, Gfx::IntPoint content_position, WebContentPage::NavigationFromPage navigation, bool image_can_be_copied, Optional<WebContentPage::NavigationFromPage> link_navigation, Optional<ByteString> link_download_filename, Optional<String> image_mime_type, Web::HTML::ResourceRequestSettings const& request_settings)
{
    prepare_inspect_element(content_position);
    m_pending_context_menu = make<PendingContextMenu>();
    m_pending_context_menu->id = ++m_context_menu_request_id;
    if (link_navigation.has_value())
        m_pending_context_menu->link = PendingContextMenu::Link { link_navigation.release_value(), move(link_download_filename) };
    m_pending_context_menu->resource = PendingContextMenu::Resource { move(navigation), Web::Fetch::Infrastructure::Request::Destination::Image, request_settings, move(image_mime_type) };

    m_image_context_menu_page = requesting_page;

    ContextMenuRequest request;
    request.kind = ContextMenuKind::Image;
    request.image_can_be_copied = image_can_be_copied;
    send_context_menu_request(move(request), content_position);
}

void ViewImplementation::did_request_media_context_menu(Badge<WebContentPage>, WebContentPage& requesting_page, Gfx::IntPoint content_position, Web::MediaContextMenu media, Optional<WebContentPage::NavigationFromPage> navigation, Web::HTML::ResourceRequestSettings const& request_settings)
{
    prepare_inspect_element(content_position);
    m_pending_context_menu = make<PendingContextMenu>();
    m_pending_context_menu->id = ++m_context_menu_request_id;
    if (navigation.has_value()) {
        auto destination = media.is_video ? Web::Fetch::Infrastructure::Request::Destination::Video : Web::Fetch::Infrastructure::Request::Destination::Audio;
        m_pending_context_menu->resource = PendingContextMenu::Resource { navigation.release_value(), destination, request_settings, {} };
    }

    m_media_context_menu_page = requesting_page;

    ContextMenuRequest request;
    request.kind = ContextMenuKind::Media;
    request.media = move(media);
    send_context_menu_request(move(request), content_position);
}

u64 ViewImplementation::add_navigation_listener(NavigationListener listener)
{
    auto id = m_next_navigation_listener_id++;
    m_navigation_listeners.set(id, move(listener));
    return id;
}

void ViewImplementation::remove_navigation_listener(u64 listener_id)
{
    m_navigation_listeners.remove(listener_id);
}

void ViewImplementation::request_close()
{
    if (m_debugger_paused) {
        resume_debugger(DebuggerResumeMode::Continue);
        set_debugger_paused(false);
    }

    if (needs_beforeunload_check()) {
        end_extension_discard();
        m_was_asked_to_close = true;
        did_change_activity();
    } else {
        // The frontend may destroy the view immediately after this for pages that cannot prompt during beforeunload.
        // Keep owning the WebContent close until the page reports that its top-level traversable has been closed.
        page().set_detached_close_pending(true);
        page().client().did_change_activity();
    }

    // https://html.spec.whatwg.org/multipage/speculative-loading.html#nav-traversal-ui:close-a-top-level-traversable
    // Browser user agents should offer users the ability to arbitrarily close any top-level traversable in their top-level traversable set.
    // For example, by clicking a "close tab" button.
    traversable().close_top_level_traversable(true);
}

void ViewImplementation::force_close()
{
    end_extension_discard();
    m_was_asked_to_close = true;
    did_change_activity();
    traversable().close_top_level_traversable(false);
}

void ViewImplementation::request_close_preflight(Function<void(bool)> on_complete)
{
    if (m_debugger_paused) {
        resume_debugger(DebuggerResumeMode::Continue);
        set_debugger_paused(false);
    }

    auto request_id = m_next_close_preflight_request_id++;
    auto page_id = page().id();
    m_pending_close_preflight_requests.set(request_id, { page_id, move(on_complete) });
    traversable().request_close_preflight([weak_this = make_weak_ptr(), request_id](bool approved) {
        if (!weak_this)
            return;
        if (auto request = weak_this->m_pending_close_preflight_requests.take(request_id); request.has_value())
            request->on_complete(approved);
    });
}

Function<void()> ViewImplementation::prepare_for_close_without_prompting()
{
    if (m_debugger_paused) {
        resume_debugger(DebuggerResumeMode::Continue);
        set_debugger_paused(false);
    }

    did_change_activity();
    page().set_detached_close_pending(true);
    return [weak_this = make_weak_ptr()] {
        if (weak_this)
            weak_this->traversable().close_top_level_traversable(false);
    };
}

void ViewImplementation::prepare_for_immediate_close()
{
    VERIFY(!needs_beforeunload_check());

    if (m_debugger_paused) {
        resume_debugger(DebuggerResumeMode::Continue);
        set_debugger_paused(false);
    }

    page().set_detached_close_pending(true);
}

// The way a frontend closes a tab with no beforeunload check to run: the view goes without waiting for its page.
void ViewImplementation::close_tab_for_testing()
{
    prepare_for_immediate_close();
    if (on_close)
        on_close();
}

}
