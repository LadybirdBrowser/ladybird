/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Hub/Application.h>
#include <Hub/ConnectionFromUI.h>
#include <Hub/HubCalls.h>
#include <Hub/HubRustFFI.h>
#include <Hub/View.h>
#include <LibURL/ExtensionScheme.h>
#include <LibWebView/DisplayCaptureManager.h>
#include <LibWebView/PageHost.h>
#include <LibWebView/PageTranslation.h>

namespace Hub {

// The backing stores of a view, as far as the view needs to know. The UI holds the images and shows them, and hears of
// each step so that it comes to the same result.
class BackingStoresInUI final : public WebView::PageBackingStores {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit BackingStoresInUI(View& view)
        : m_view(view)
    {
    }

private:
    // The UI imports these images, so they're checked here first: A publication the UI would refuse is refused here as
    // well, and never sent, so both come to the same result.
    virtual ErrorOr<void> install(Vector<i32> bitmap_ids, Vector<Gfx::SharedImage> backing_stores) override
    {
        TRY(check_installed_backing_stores(backing_stores));
        track_installed_backing_stores(bitmap_ids);
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewInstallBackingStores>(m_view.view_id(), m_view.page().id().value(), move(bitmap_ids), move(backing_stores));
        m_view.did_install_backing_stores_in_ui();
        return {};
    }

    virtual ErrorOr<void> add(Vector<i32> bitmap_ids, Vector<Gfx::SharedImage> backing_stores) override
    {
        TRY(check_added_backing_stores(backing_stores));
        track_added_backing_stores(bitmap_ids);
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewAddBackingStores>(m_view.view_id(), move(bitmap_ids), move(backing_stores));
        return {};
    }

    virtual void retire(ReadonlySpan<i32> bitmap_ids) override
    {
        if (refuses_backing_stores())
            return;
        PageBackingStores::retire(bitmap_ids);
        if (auto* ui = ConnectionFromUI::the()) {
            Vector<i32> retired_bitmap_ids;
            retired_bitmap_ids.append(bitmap_ids.data(), bitmap_ids.size());
            ui->send<Messages::HubClient::ViewRetireBackingStores>(m_view.view_id(), move(retired_bitmap_ids));
        }
    }

    // The UI hands back the backing stores it presents from, other than those of a refused installation, which it never
    // got: Those go straight back from here.
    virtual PresentationResult present(i32 bitmap_id, Gfx::IntSize size, double device_pixel_ratio) override
    {
        if (refuses_backing_stores()) {
            m_view.page().release_presented_bitmap(bitmap_id);
            return { .did_swap = false, .bitmap_id_to_release = bitmap_id };
        }
        auto result = PageBackingStores::present(bitmap_id, size, device_pixel_ratio);
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewPresentBackingStore>(m_view.view_id(), m_view.page().id().value(), bitmap_id, size, device_pixel_ratio);
        return result;
    }

    virtual void keep_front_as_backup() override
    {
        PageBackingStores::keep_front_as_backup();
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewKeepFrontBackingStoreAsBackup>(m_view.view_id());
    }

    virtual void clear_backup() override
    {
        PageBackingStores::clear_backup();
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewClearBackupBackingStore>(m_view.view_id());
    }

    virtual void clear() override
    {
        PageBackingStores::clear();
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewClearBackingStores>(m_view.view_id());
    }

    View& m_view;
};

// NB: The views of private windows may have a theme of their own, which is not that of the browser.
static void take_browser_system_theme(View const& view, Core::AnonymousBuffer const& theme)
{
    if (view.is_private() == WebView::IsPrivate::No)
        Application::the().set_browser_system_theme(theme);
}

View::View(InitialState initial_state)
    : ViewImplementation(initial_state.is_private)
    , m_system_theme(move(initial_state.system_theme))
    , m_screen_rects(move(initial_state.screen_rects))
    , m_websites_prefer_dark(initial_state.websites_prefer_dark)
    , m_is_tab(initial_state.is_tab)
{
    m_device_pixel_ratio = initial_state.device_pixel_ratio;
    m_is_extension_popup = initial_state.is_extension_popup;
    m_extension_sidebar_window = initial_state.extension_sidebar_window;
    m_maximum_frames_per_second = initial_state.maximum_frames_per_second;
    m_display_id = initial_state.display_id;
    m_high_dynamic_range_headroom = initial_state.high_dynamic_range_headroom;
    set_scales_frames_to_fit(initial_state.scales_frames_to_fit);
    m_backing_stores = make<BackingStoresInUI>(*this);
    forward_callbacks_to_ui(initial_state.is_tab);

    if (initial_state.owner_view_id.has_value()) {
        if (auto owner_view = find_view_by_id(*initial_state.owner_view_id); owner_view.has_value())
            set_owner_view(*owner_view);
    }
    if (auto* page_host = initial_state.page_host_id.has_value() ? WebView::PageHost::find(*initial_state.page_host_id) : nullptr)
        page_host->add_view(*this);
    set_page_background_color_to_system_canvas(m_websites_prefer_dark);
    take_browser_system_theme(*this, m_system_theme);
}

ErrorOr<void> View::initialize(Optional<WebView::CanonicalTraversable&> traversable)
{
    return initialize_tab(Web::HTML::VisibilityState::Hidden, traversable);
}

View::InitialState View::initial_state_for_related_view() const
{
    return {
        .is_private = is_private(),
        .device_pixel_ratio = device_pixel_ratio(),
        .maximum_frames_per_second = maximum_frames_per_second(),
        .display_id = display_id(),
        .high_dynamic_range_headroom = m_high_dynamic_range_headroom,
        .system_theme = m_system_theme,
        .screen_rects = m_screen_rects,
        .owner_view_id = {},
        // A page that this one opens most often shows in the same window. The UI moves it where it does not.
        .page_host_id = page_host() ? Optional<u64> { page_host()->id() } : Optional<u64> {},
        .websites_prefer_dark = m_websites_prefer_dark,
        .is_tab = true,
    };
}

Gfx::IntSize View::screen_size() const
{
    if (!m_screen_rects.has_value() || m_screen_rects->main_screen_index >= m_screen_rects->available_rects.size())
        return m_viewport_size.to_type<int>();
    return m_screen_rects->available_rects[m_screen_rects->main_screen_index].size().to_type<int>();
}

void View::set_viewport(Web::DevicePixelSize size, double device_pixel_ratio)
{
    m_viewport_size = size;
    m_device_pixel_ratio = device_pixel_ratio;
    handle_resize();
}

void View::set_system_theme(Core::AnonymousBuffer theme)
{
    m_system_theme = move(theme);
    update_system_theme(m_system_theme);
    take_browser_system_theme(*this, m_system_theme);
}

void View::set_screen_rects(ScreenRects screen_rects)
{
    m_screen_rects = move(screen_rects);
    update_screen_rects();
}

void View::did_unregister_view_id()
{
    FFI::hub_did_close_browsing_context(&Application::the().browser(), view_id());
}

// NB: The UI may keep the tab, such as when the user sees it after all. It then stays as it is.
void View::did_request_discard(u64 generation)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::ViewDiscard>(view_id(), generation);
}

// A newer dialog or picker of the view took the place of the one that this is the reply for.
template<typename T>
static bool was_superseded(IPC::ReplyOr<T> const& reply)
{
    return reply.is_error() && reply.error() == IPC::ReplyError::Cancelled;
}

template<typename Event>
static auto forward_event(View& view)
{
    return [&view](auto const&... arguments) {
        if (auto* ui = ConnectionFromUI::the()) {
            view.push_state_to_ui();
            ui->send<Event>(view.view_id(), arguments...);
        }
    };
}

void View::forward_callbacks_to_ui(bool is_tab)
{
    on_refresh_extension_menu = [this](u64 request_id, WebView::ExtensionMenu const& menu) {
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewRefreshExtensionMenu>(view_id(), request_id, menu);
    };

    on_favicon_change = [this](Optional<Gfx::Bitmap const&> favicon, Optional<URL::URL const&> icon_url) {
        if (auto* ui = ConnectionFromUI::the()) {
            push_state_to_ui();
            Vector<URL::URL> redirect_sources;
            if (favicon.has_value())
                redirect_sources = traversable().active_document().favicon_redirect_sources();
            ui->send<Messages::HubClient::ViewFaviconChange>(view_id(), favicon.map([](auto const& bitmap) { return bitmap.to_shareable_bitmap(); }), icon_url.copy(), move(redirect_sources));
        }
    };

#if defined(AK_OS_MACOS)
    on_request_dictionary_lookup = [this](WebView::DictionaryLookup const& lookup, Gfx::IntPoint position) {
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewRequestDictionaryLookup>(view_id(), lookup, position);
    };
#endif

    add_navigation_listener({
        .on_load_start = [this](URL::URL const& url) {
            if (auto* ui = ConnectionFromUI::the()) {
                push_state_to_ui();
                m_loading_navigation_id = traversable().tracked_load_navigation_id();
                ui->send<Messages::HubClient::ViewNavigationLoadStart>(view_id(), url);
            } },
        .on_load_finish = [this](URL::URL const& url) {
            if (auto* ui = ConnectionFromUI::the()) {
                push_state_to_ui();
                m_loading_navigation_id.clear();
                ui->send<Messages::HubClient::ViewNavigationLoadFinish>(view_id(), url);
            } },
    });

    // NB: What the view does differs on whether it has these, so a view that the UI will not answer for must not.
    if (is_tab || extension_sidebar_window().has_value()) {
        on_request_before_unload = [this](String const& source, Function<void(bool)> on_complete) {
            auto* ui = ConnectionFromUI::the();
            if (!ui) {
                on_complete(true);
                return;
            }
            push_state_to_ui();
            m_dialog_replies.cancel_all();
            FFI::async_view_request_before_unload(ui->service(), view_id(), source, m_dialog_replies.track([this, on_complete = move(on_complete)](IPC::ReplyOr<bool> reply) {
                if (has_traversable() && traversable().has_open_dialog() && !was_superseded(reply))
                    on_complete(reply.value_or(true));
            }));
        };

        on_request_permission = [this](WebView::PermissionPromptRequest const& request, WebView::PermissionPromptCallback on_outcome) {
            auto* ui = ConnectionFromUI::the();
            if (!ui) {
                on_outcome(Web::Permissions::PromptOutcome::Dismissed);
                return;
            }
            push_state_to_ui();
            FFI::async_view_request_permission(ui->service(), view_id(), request, m_permission_replies.track([on_outcome = move(on_outcome)](IPC::ReplyOr<Web::Permissions::PromptOutcome> reply) {
                if (!was_superseded(reply))
                    on_outcome(reply.value_or(Web::Permissions::PromptOutcome::Dismissed));
            }));
        };

        on_cancel_permission_prompts = [this] { m_permission_replies.cancel_all(); };

        on_request_display_capture_choice = [this](u64 choice_id, ScreenCapture::SelectionOptions options, URL::Origin const& origin_of_asking_document) {
            auto* ui = ConnectionFromUI::the();
            if (!ui) {
                answer_display_capture_choice(choice_id, {});
                return;
            }
            push_state_to_ui();
            FFI::async_view_request_display_capture_choice(ui->service(), view_id(), options, origin_of_asking_document, m_display_capture_choice.track([this, choice_id](IPC::ReplyOr<Optional<WebView::DisplayCaptureChoice>> reply) {
                if (!was_superseded(reply))
                    answer_display_capture_choice(choice_id, reply.value_or({}));
            }));
        };

        // NB: The Hub asks for one choice at a time in the whole browser.
        on_withdraw_display_capture_choice = [this](u64) { m_display_capture_choice.cancel_all(); };

        on_request_security_key_prompt = [this](WebView::SecurityKeyPromptKind kind, String const& rp_id, ReadonlyBytes qr_code, Function<void()> on_cancel) {
            auto* ui = ConnectionFromUI::the();
            if (!ui) {
                on_cancel();
                return;
            }
            m_security_key_prompt.cancel_all();
            push_state_to_ui();
            FFI::async_view_request_security_key_prompt(ui->service(), view_id(), kind, rp_id, qr_code, m_security_key_prompt.track([on_cancel = move(on_cancel)](IPC::ReplyOr<void> reply) {
                if (!reply.is_error())
                    on_cancel();
            }));
        };

        on_update_phone_prompt = [this](WebView::PhonePromptState state) {
            if (auto* ui = ConnectionFromUI::the())
                ui->send<Messages::HubClient::ViewUpdatePhonePrompt>(view_id(), state);
        };

        on_dismiss_passkey_prompt = [this] {
            m_security_key_prompt.cancel_all();
            if (auto* ui = ConnectionFromUI::the())
                ui->send<Messages::HubClient::ViewDismissPasskeyPrompt>(view_id());
        };

        on_request_pin = [this](WebView::PinPromptReason reason, String const& rp_id, Function<void(Optional<String>)> on_pin) {
            auto* ui = ConnectionFromUI::the();
            if (!ui) {
                on_pin({});
                return;
            }
            push_state_to_ui();
            FFI::async_view_request_pin(ui->service(), view_id(), reason, rp_id, m_replies.track([on_pin = move(on_pin)](IPC::ReplyOr<Optional<String>> reply) {
                on_pin(reply.value_or({}));
            }));
        };

        on_show_passkey_message = [this](WebView::PasskeyMessage message, String const& rp_id) {
            if (auto* ui = ConnectionFromUI::the())
                ui->send<Messages::HubClient::ViewShowPasskeyMessage>(view_id(), message, rp_id);
        };

        on_request_passkey_choice = [this](WebView::PasskeyChoiceKind kind, String const& rp_id, Vector<Utf16String> const& options, WebView::PasskeyChoiceCallback on_choice) {
            auto* ui = ConnectionFromUI::the();
            if (!ui) {
                on_choice({});
                return;
            }
            push_state_to_ui();
            FFI::async_view_request_passkey_choice(ui->service(), view_id(), kind, rp_id, options, m_replies.track([on_choice = move(on_choice)](IPC::ReplyOr<Optional<u32>> reply) {
                on_choice(reply.value_or({}));
            }));
        };
    }

    if (is_tab || extension_sidebar_window().has_value() || is_extension_popup()) {
        on_request_external_url_confirmation = [this](URL::URL const& url, URL::Origin const& initiator_origin, WebView::ExternalURLHandler const& handler, Function<void(bool)> on_complete) {
            auto* ui = ConnectionFromUI::the();
            if (!ui) {
                on_complete(false);
                return;
            }
            push_state_to_ui();
            FFI::async_view_request_external_url_confirmation(ui->service(), view_id(), url, initiator_origin, handler.application_name(), m_replies.track([on_complete = move(on_complete)](IPC::ReplyOr<bool> reply) {
                on_complete(reply.value_or(false));
            }));
        };

        on_request_date_picker = [this](auto const& input_type, auto const& value, auto const& minimum, auto const& maximum) {
            m_date_picker_replies.cancel_all();
            if (auto* ui = ConnectionFromUI::the()) {
                push_state_to_ui();
                FFI::async_view_request_date_picker(ui->service(), view_id(), input_type, value, minimum, maximum, m_date_picker_replies.track([this](IPC::ReplyOr<Optional<Utf16String>> reply) {
                    if (!was_superseded(reply))
                        date_picker_closed(reply.value_or({}));
                }));
            }
        };
    }

    if (is_tab) {
        on_new_web_view = [this](Web::HTML::ActivateTab activate_tab, Web::HTML::WebViewHints hints, WebView::CanonicalTraversable& traversable) {
            auto& view = Application::the().create_view(initial_state_for_related_view(), traversable);
            if (auto* ui = ConnectionFromUI::the()) {
                push_state_to_ui();
                ui->send<Messages::HubClient::ViewOpenNewView>(view_id(), view.view_id(), view.current_state(), activate_tab, hints);
            }
            return view.handle();
        };
    } else if (is_extension_popup()) {
        // A page that the popup of an extension opens, by window.open() or a link, opens in a tab of the window of the
        // tab that the popup is part of, as the popup goes away when the user leaves it.
        on_new_web_view = [this](Web::HTML::ActivateTab, Web::HTML::WebViewHints, WebView::CanonicalTraversable& traversable) -> String {
            // NB: Without a window to show it in, the page gets no view, which nothing could close.
            auto* ui = ConnectionFromUI::the();
            if (!ui || !owner_view_id().has_value())
                return {};
            auto& view = Application::the().create_view(initial_state_for_related_view(), traversable);
            ui->send<Messages::HubClient::ViewOpenNewView>(*owner_view_id(), view.view_id(), view.current_state(), Web::HTML::ActivateTab::Yes, Web::HTML::WebViewHints {});
            return view.handle();
        };
    }

    on_finish_handling_key_event = [this](Web::KeyEvent const& event) {
        // NB: Input that the Hub came up with itself, such as WebDriver's, is nothing the UI knows about.
        auto input_id = ConnectionFromUI::input_id_of(event.browser_data.ptr());
        if (!input_id.has_value())
            return;
        if (auto* ui = ConnectionFromUI::the()) {
            push_state_to_ui();
            ui->send<Messages::HubClient::ViewFinishHandlingKeyEvent>(view_id(), *input_id, event.clone_without_browser_data());
        }
    };

    on_finish_handling_mouse_event = [this](Web::MouseEvent const& event, Web::EventResult result) {
        // NB: Input that the Hub came up with itself, such as WebDriver's, is nothing the UI knows about.
        auto input_id = ConnectionFromUI::input_id_of(event.browser_data.ptr());
        if (!input_id.has_value())
            return;
        if (auto* ui = ConnectionFromUI::the()) {
            push_state_to_ui();
            ui->send<Messages::HubClient::ViewFinishHandlingMouseEvent>(view_id(), *input_id, event.clone_without_browser_data(), result);
        }
    };

    on_finish_handling_drag_event = [this](Web::DragEvent const& event) {
        // NB: Input that the Hub came up with itself, such as WebDriver's, is nothing the UI knows about.
        auto input_id = ConnectionFromUI::input_id_of(event.browser_data.ptr());
        if (!input_id.has_value())
            return;
        if (auto* ui = ConnectionFromUI::the()) {
            push_state_to_ui();
            ui->send<Messages::HubClient::ViewFinishHandlingDragEvent>(view_id(), *input_id, event.clone_without_browser_data());
        }
    };

    on_load_start = forward_event<Messages::HubClient::ViewLoadStart>(*this);
    on_load_finish = forward_event<Messages::HubClient::ViewLoadFinish>(*this);
    on_activate_tab = forward_event<Messages::HubClient::ViewActivateTab>(*this);
    on_activate_tab_and_window = forward_event<Messages::HubClient::ViewActivateTabAndWindow>(*this);
    on_close = forward_event<Messages::HubClient::ViewClose>(*this);
    on_link_hover = forward_event<Messages::HubClient::ViewLinkHover>(*this);
    on_link_unhover = forward_event<Messages::HubClient::ViewLinkUnhover>(*this);
    on_title_change = forward_event<Messages::HubClient::ViewTitleChange>(*this);
    on_url_change = forward_event<Messages::HubClient::ViewUrlChange>(*this);
    on_loading_state_change = forward_event<Messages::HubClient::ViewLoadingStateChange>(*this);
    on_top_level_navigation_commit = [this, forward = forward_event<Messages::HubClient::ViewTopLevelNavigationCommit>(*this)] {
        auto commits_load = m_loading_navigation_id.has_value() && traversable().active_document_load().navigation_id == m_loading_navigation_id;
        forward(commits_load);
    };
    on_browser_history_traversal_complete = forward_event<Messages::HubClient::ViewBrowserHistoryTraversalComplete>(*this);
    on_cursor_change = forward_event<Messages::HubClient::ViewCursorChange>(*this);
    on_input_method_state_change = forward_event<Messages::HubClient::ViewInputMethodStateChange>(*this);
    on_enter_tooltip_area = forward_event<Messages::HubClient::ViewEnterTooltipArea>(*this);
    on_leave_tooltip_area = forward_event<Messages::HubClient::ViewLeaveTooltipArea>(*this);
    on_content_blocking_change = forward_event<Messages::HubClient::ViewContentBlockingChange>(*this);
    on_request_alert = [this](auto const& origin, auto const& message) {
        m_dialog_replies.cancel_all();
        if (auto* ui = ConnectionFromUI::the()) {
            push_state_to_ui();
            FFI::async_view_request_alert(ui->service(), view_id(), origin, message, m_dialog_replies.track([this](IPC::ReplyOr<void> reply) {
                if (!was_superseded(reply) && has_traversable() && traversable().has_open_dialog())
                    alert_closed();
            }));
        }
    };
    on_request_confirm = [this](auto const& origin, auto const& message) {
        m_dialog_replies.cancel_all();
        if (auto* ui = ConnectionFromUI::the()) {
            push_state_to_ui();
            FFI::async_view_request_confirm(ui->service(), view_id(), origin, message, m_dialog_replies.track([this](IPC::ReplyOr<bool> reply) {
                if (!was_superseded(reply) && has_traversable() && traversable().has_open_dialog())
                    confirm_closed(reply.value_or(false));
            }));
        }
    };
    on_request_prompt = [this](auto const& origin, auto const& message, auto const& default_value) {
        m_dialog_replies.cancel_all();
        if (auto* ui = ConnectionFromUI::the()) {
            push_state_to_ui();
            FFI::async_view_request_prompt(ui->service(), view_id(), origin, message, default_value, m_dialog_replies.track([this](IPC::ReplyOr<Optional<Utf16String>> reply) {
                if (!was_superseded(reply) && has_traversable() && traversable().has_open_dialog())
                    prompt_closed(reply.value_or({}));
            }));
        }
    };
    on_withdraw_dialog = [this] { m_dialog_replies.cancel_all(); };
    on_withdraw_date_picker = [this] { m_date_picker_replies.cancel_all(); };
    on_withdraw_file_picker = [this] { m_file_picker_replies.cancel_all(); };
    on_request_set_prompt_text = forward_event<Messages::HubClient::ViewRequestSetPromptText>(*this);
    on_before_browser_initiated_navigation = forward_event<Messages::HubClient::ViewBeforeBrowserInitiatedNavigation>(*this);
    on_history_traversal_from_input = [this](Web::InputEvent const& event) {
        auto input_id = event.visit(
            [](Web::PinchEvent const&) -> Optional<u64> { return {}; },
            [](auto const& event) { return ConnectionFromUI::input_id_of(event.browser_data.ptr()); });
        // NB: Input that the Hub came up with itself, such as WebDriver's, is nothing the UI knows about.
        if (!input_id.has_value())
            return;
        if (auto* ui = ConnectionFromUI::the()) {
            push_state_to_ui();
            ui->send<Messages::HubClient::ViewHistoryTraversalFromInput>(view_id(), *input_id);
        }
    };
    on_request_accept_dialog = forward_event<Messages::HubClient::ViewRequestAcceptDialog>(*this);
    on_request_dismiss_dialog = forward_event<Messages::HubClient::ViewRequestDismissDialog>(*this);
    on_request_website_issue_report = forward_event<Messages::HubClient::ViewRequestWebsiteIssueReport>(*this);
    on_request_screenshot = forward_event<Messages::HubClient::ViewRequestScreenshot>(*this);
    on_accessibility_tree_received = forward_event<Messages::HubClient::ViewAccessibilityTreeReceived>(*this);
    on_accessibility_tree_changed = forward_event<Messages::HubClient::ViewAccessibilityTreeChanged>(*this);
    on_accessibility_focus_changed = forward_event<Messages::HubClient::ViewAccessibilityFocusChanged>(*this);
    on_restore_window = forward_event<Messages::HubClient::ViewRestoreWindow>(*this);
    on_reposition_window = forward_event<Messages::HubClient::ViewRepositionWindow>(*this);
    on_resize_window = forward_event<Messages::HubClient::ViewResizeWindow>(*this);
    on_maximize_window = forward_event<Messages::HubClient::ViewMaximizeWindow>(*this);
    on_minimize_window = forward_event<Messages::HubClient::ViewMinimizeWindow>(*this);
    on_fullscreen_window = forward_event<Messages::HubClient::ViewFullscreenWindow>(*this);
    on_exit_fullscreen_window = forward_event<Messages::HubClient::ViewExitFullscreenWindow>(*this);

    on_request_authentication = [this](auto request_id, auto const& url, auto navigates_top_level_traversable) {
        if (auto* ui = ConnectionFromUI::the()) {
            push_state_to_ui();
            FFI::async_view_request_authentication(ui->service(), view_id(), url, navigates_top_level_traversable == NavigatesTopLevelTraversable::Yes, m_authentication_reply.track([this, request_id](IPC::ReplyOr<Messages::HubClient::ViewRequestAuthenticationResponse> reply) {
                if (reply.is_error() || !reply.value().username().has_value())
                    return authentication_closed(request_id, {});
                authentication_closed(request_id, WebView::AuthenticationStore::Credentials { reply.value().username()->to_byte_string(), reply.value().password().to_byte_string() });
            }));
        } else {
            authentication_closed(request_id, {});
        }
    };

    // NB: The UI is asked for one authentication at a time.
    on_cancel_authentication_request = [this](auto) { m_authentication_reply.cancel_all(); };

    on_page_cover_change = [this](bool is_covered) {
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewPageCoverChange>(view_id(), is_covered);
    };

    on_pointer_lock_change = [this](bool locked, String const& host) {
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewPointerLockChange>(view_id(), locked, host);
        else if (locked)
            did_capture_pointer();
    };

    on_request_color_picker = forward_event<Messages::HubClient::ViewRequestColorPicker>(*this);
    on_withdraw_color_picker = forward_event<Messages::HubClient::ViewWithdrawColorPicker>(*this);

    on_request_paste_confirmation = [this](Function<void(bool)> on_answer) {
        auto* ui = ConnectionFromUI::the();
        if (!ui) {
            on_answer(false);
            return;
        }
        push_state_to_ui();
        FFI::async_view_request_paste_confirmation(ui->service(), view_id(), m_paste_confirmation.track([on_answer = move(on_answer)](IPC::ReplyOr<bool> reply) {
            if (!was_superseded(reply))
                on_answer(reply.value_or(false));
        }));
    };

    on_cancel_paste_confirmation = [this] { m_paste_confirmation.cancel_all(); };

    on_tab_indicator_change = forward_event<Messages::HubClient::ViewTabIndicatorChange>(*this);
    on_request_file_picker = [this](auto const& accepted_file_types, auto const& allow_multiple_files) {
        m_file_picker_replies.cancel_all();
        if (auto* ui = ConnectionFromUI::the()) {
            push_state_to_ui();
            FFI::async_view_request_file_picker(ui->service(), view_id(), accepted_file_types, allow_multiple_files, m_file_picker_replies.track([this](IPC::ReplyOr<Vector<Web::HTML::SelectedFile>> reply) {
                if (!was_superseded(reply))
                    file_picker_closed(reply.value_or({}));
            }));
        }
    };

    on_show_validation_message = [this](auto position, auto const& message) {
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewShowValidationMessage>(view_id(), position, message);
    };

    on_request_select_dropdown = [this](auto const& select_rect, auto const& item_font_size, auto const& items) {
        m_select_dropdown.cancel_all();
        if (auto* ui = ConnectionFromUI::the()) {
            push_state_to_ui();
            FFI::async_view_request_select_dropdown(ui->service(), view_id(), select_rect, item_font_size, items, m_select_dropdown.track([this](IPC::ReplyOr<Optional<u32>> reply) {
                if (!was_superseded(reply))
                    select_dropdown_closed(reply.value_or({}));
            }));
        }
    };
    on_update_select_dropdown = forward_event<Messages::HubClient::ViewUpdateSelectDropdown>(*this);
    on_close_select_dropdown = [this] { m_select_dropdown.cancel_all(); };
    on_picture_in_picture_control_activated = forward_event<Messages::HubClient::ViewPictureInPictureControlActivated>(*this);
    on_find_in_page = forward_event<Messages::HubClient::ViewFindInPage>(*this);
    on_page_background_color_change = forward_event<Messages::HubClient::ViewPageBackgroundColorChange>(*this);
    on_screen_wake_lock_state_changed = forward_event<Messages::HubClient::ViewScreenWakeLockStateChanged>(*this);
    on_web_content_crashed = forward_event<Messages::HubClient::ViewWebContentCrashed>(*this);
    on_crash_overlay_state_change = forward_event<Messages::HubClient::ViewCrashOverlayStateChange>(*this);
    on_crash_report_saved = forward_event<Messages::HubClient::ViewCrashReportSaved>(*this);
    on_performance_stats = forward_event<Messages::HubClient::ViewPerformanceStats>(*this);

    on_compositor_layers_change = [this](auto const&... arguments) {
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewCompositorLayersChange>(view_id(), arguments...);
    };
}

ViewState View::current_state() const
{
    ViewState state;
    state.url = url();
    state.displayed_url = displayed_url();
    state.deferred_first_load = deferred_first_load();
    state.title = title();
    state.handle = handle();
    state.is_loading = is_loading();
    state.zoom_level = zoom_level();
    state.can_navigate_back = can_navigate_back();
    state.can_navigate_forward = can_navigate_forward();
    state.is_node_picker_active = is_node_picker_active();
    if (has_traversable()) {
        if (URL::is_extension_scheme(state.url.scheme())) {
            auto const& creation_url = traversable().active_document().creation_url();
            if (creation_url != state.url)
                state.extension_document_url = creation_url;
        }
        auto& translation = const_cast<View&>(*this).page_translation();
        state.is_translated = translation.is_translated();
        state.translation_offered = translation.is_offered();
        for (auto const& target : translation.target_languages()) {
            state.translation_targets.append({
                .language = target.language,
                .needs_download = target.needs_download,
                .faster_after_download = target.faster_after_download,
                .higher_quality_available = target.higher_quality_available,
                .downloading = target.downloading,
                .languages_to_download = target.languages_to_download,
            });
        }
        state.translation_target_language = translation.target_language();
        state.translation_prefers_higher_quality = Application::settings().translation_prefers_higher_quality();
    }
    state.input_method_state = input_method_state();
    state.page_mute_state = page_mute_state();
    state.visible_tab_indicators = visible_tab_indicators();
    state.shared_display_sources = shared_display_sources();
    state.page_background_color = page_background_color();
    state.crash_overlay_active = crash_overlay_active();
    state.crash_report_name = crash_report_name();
    state.crash_report_website = crash_report_website();
    state.crash_overlay_failed_url = crash_overlay_failed_url();
    state.crash_overlay_is_for_memory_limit = crash_overlay_is_for_memory_limit();
    state.host_for_settings = current_host_for_settings();
    state.can_report_website_issue = can_report_website_issue();
    state.can_undo = can_undo();
    state.can_redo = can_redo();
    state.permission_origin = permission_origin();
    if (has_traversable()) {
        state.content_blocking_snapshot = content_blocking_snapshot();
        state.site_permission_rows = site_permission_rows();
        state.can_view_source = can_view_source();
        if (auto page = traversable().display_page(); page && page->is_open())
            state.web_content_pid = web_content_pid();
    }
    return state;
}

void View::push_state_to_ui()
{
    auto* ui = ConnectionFromUI::the();
    if (!ui || !has_traversable())
        return;

    auto event = MUST(Messages::HubClient::ViewStateChanged::static_encode(view_id(), current_state()));
    if (!ConnectionFromUI::can_send(event))
        return;
    auto attachments = IPC::release_raw_attachments(event.take_attachments());
    FFI::hub_send_view_state(&ui->service(), view_id(), event.data().span(), attachments);
}

void View::did_accept_presented_backing_store(i32 bitmap_id, Gfx::IntRect damage_rect)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::ViewAcceptPresentedBackingStore>(view_id(), bitmap_id, damage_rect);
}

// The UI goes on showing what it has of the view, its backing stores or the frame of the view shown before, until it
// hears of a frame of the view shown in the remote layer.
void View::did_change_how_page_host_shows_view()
{
    if (auto* ui = ConnectionFromUI::the())
        FFI::hub_await_first_frame(&ui->service(), view_id(), page_host() && page_host()->shows_in_remote_layer(*this));
}

// The UI shows the backing stores it was given, as when a page from another process comes to display the tab, until it
// hears of a frame shown in the remote layer again.
void View::did_install_backing_stores_in_ui()
{
    if (auto* ui = ConnectionFromUI::the())
        FFI::hub_await_first_frame(&ui->service(), view_id(), page_host() && page_host()->shows_in_remote_layer(*this));
}

void View::did_present_frame_in_remote_layer(Gfx::IntSize size, double device_pixel_ratio)
{
    if (auto* ui = ConnectionFromUI::the(); ui && FFI::hub_did_present_frame(&ui->service(), view_id()))
        ui->send<Messages::HubClient::ViewDidPresentFrameInRemoteLayer>(view_id(), size, device_pixel_ratio);
}

void View::prepare_page_for_navigable(WebView::WebContentPage& page)
{
    ViewImplementation::prepare_page_for_navigable(page);

    update_compositor_display_metadata(page);
}

void View::update_zoom()
{
    ViewImplementation::update_zoom();
    push_state_to_ui();
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::ViewUpdateZoom>(view_id());
}

void View::read_clipboard_item(Function<void(Web::Clipboard::SystemClipboardItem)> on_read) const
{
    WebView::Application::the().read_clipboard_item(move(on_read));
}

void View::did_request_context_menu(WebView::ContextMenuRequest request)
{
    if (auto* ui = ConnectionFromUI::the()) {
        push_state_to_ui();
        ui->send<Messages::HubClient::ViewRequestContextMenu>(view_id(), move(request));
    }
}

void View::did_make_link_to_highlight(Optional<URL::URL> url)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::ViewDidMakeLinkToHighlight>(view_id(), move(url));
}

void View::did_change_session_history(WebView::SessionHistorySnapshot const& history, URL::URL const& url)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::ViewSessionHistoryChanged>(view_id(), history, url);
}

void View::did_visit_page(URL::URL const& url, Optional<String> const& title, WebView::HistoryVisitTransition transition)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::ViewVisitedPage>(view_id(), url, title, transition);
}

void View::did_change_visited_page_title(URL::URL const& url, String const& title)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::ViewVisitedPageTitleChange>(view_id(), url, title);
}

}
