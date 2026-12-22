/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Hub/Application.h>
#include <Hub/ConnectionFromUI.h>
#include <Hub/HubCalls.h>
#include <Hub/Proxies.h>
#include <LibWebView/Application.h>

namespace Hub {

PictureInPictureWindowInUI::PictureInPictureWindowInUI(View& view, u64 owner_view_id, Gfx::IntSize video_size, Gfx::IntSize initial_size)
    : m_view(view)
    , m_view_id(view.view_id())
    , m_size(initial_size)
{
    report_page_close_of(view);
    if (auto* ui = ConnectionFromUI::the())
        FFI::hub_open_picture_in_picture(&ui->service(), m_view_id, owner_view_id, this, video_size.width(), video_size.height());
}

PictureInPictureWindowInUI::~PictureInPictureWindowInUI()
{
    if (auto* ui = ConnectionFromUI::the())
        FFI::hub_close_picture_in_picture(&ui->service(), m_view_id);
}

void FFI::hub_pip_did_resize(PictureInPictureWindowInUI* window, i32 width, i32 height)
{
    window->did_resize({ width, height });
}

void FFI::hub_pip_did_close(PictureInPictureWindowInUI* window, bool video_keeps_playing)
{
    window->did_close(video_keeps_playing);
}

void PictureInPictureWindowInUI::did_resize(Gfx::IntSize size)
{
    m_size = size;
    if (on_resize)
        on_resize(size);
}

void PictureInPictureWindowInUI::did_close(bool video_keeps_playing)
{
    if (on_close)
        on_close(video_keeps_playing ? VideoKeepsPlaying::Yes : VideoKeepsPlaying::No);
}

void PictureInPictureWindowInUI::hide()
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::PipHide>(m_view_id);
}

void PictureInPictureWindowInUI::set_video_size(Gfx::IntSize video_size)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::PipSetVideoSize>(m_view_id, video_size);
}

// The UI shows the popup under the toolbar button of the extension, in the window of the tab that it is part of. It makes
// the popup at once, so that it has the frames of the page by the time that the popup is ready to show. The popup takes
// no input until the UI says that it shows it.
ExtensionPopupInUI::ExtensionPopupInUI(View& view, u64 owner_view_id, String extension_id)
    : ExtensionPopup(owner_view_id, move(extension_id))
    , m_view(view)
    , m_view_id(view.view_id())
{
    attach_to_view();
    m_view.set_accepts_input(false);
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::ExtensionPopupOpen>(m_view_id, owner_view_id, this->extension_id(), size());
}

ExtensionPopupInUI::~ExtensionPopupInUI()
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::ExtensionPopupClose>(m_view_id);
    Application::the().destroy_view(m_view_id);
}

void ExtensionPopupInUI::did_resize(Gfx::IntSize size)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::ExtensionPopupResize>(m_view_id, size);
}

void ExtensionPopupInUI::did_become_ready_to_show()
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::ExtensionPopupShow>(m_view_id);
}

void MediaSessionPlatformBackendInUI::update(Optional<WebView::NowPlayingState> const& state)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::MediaSessionUpdate>(state);
}

static NotificationBackendInUI* s_notification_backend;

NotificationBackendInUI::NotificationBackendInUI()
{
    s_notification_backend = this;
}

NotificationBackendInUI::~NotificationBackendInUI()
{
    s_notification_backend = nullptr;
}

NotificationBackendInUI* NotificationBackendInUI::the()
{
    return s_notification_backend;
}

void NotificationBackendInUI::show(WebView::PlatformNotification const& notification)
{
    Optional<Gfx::ShareableBitmap> icon;
    if (notification.icon)
        icon = notification.icon->to_shareable_bitmap();
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::NotificationShow>(notification.id, notification.page_id.value(), notification.replaces, notification.data, notification.attribution, move(icon));
}

void NotificationBackendInUI::close(u64 id)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::NotificationClose>(id);
}

static GeolocationProviderInUI* s_geolocation_provider = nullptr;

GeolocationProviderInUI::GeolocationProviderInUI()
{
    s_geolocation_provider = this;
    if (auto const* info = Application::the().ui_info(); info && info->location_authorization.has_value())
        m_authorization = *info->location_authorization;
    // NB: The UI's provider tells the Hub whenever the authorization changes, but only once it exists.
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::GeolocationStart>();
}

GeolocationProviderInUI::~GeolocationProviderInUI()
{
    s_geolocation_provider = nullptr;
    if (auto* ui = ConnectionFromUI::the())
        FFI::hub_clear_position_requests(&ui->service());
}

GeolocationProviderInUI* GeolocationProviderInUI::the()
{
    return s_geolocation_provider;
}

static Core::GeolocationError position_unavailable()
{
    return { Core::GeolocationError::Type::PositionUnavailable, "The location provider is not available"_string };
}

ErrorOr<Core::GeolocationProvider::RequestId, Core::GeolocationError> GeolocationProviderInUI::request_current_position(SuccessCallback on_success, ErrorCallback on_error)
{
    auto* ui = ConnectionFromUI::the();
    if (!ui)
        return position_unavailable();
    auto id = FFI::hub_start_position_request(&ui->service());
    FFI::async_geolocation_request_position(ui->service(), id, m_positions.track([id, on_success = move(on_success), on_error = move(on_error)](IPC::ReplyOr<GeolocationResult> result) {
        auto* ui = ConnectionFromUI::the();
        if (!ui || !FFI::hub_take_position_request(&ui->service(), id))
            return;
        if (result.is_error())
            return on_error(position_unavailable());
        result.value().visit(
            [&](Core::GeolocationCoordinates& coordinates) { on_success(move(coordinates)); },
            [&](Core::GeolocationError& error) { on_error(move(error)); });
    }));
    return id;
}

void GeolocationProviderInUI::cancel_current_position_request(RequestId id)
{
    if (auto* ui = ConnectionFromUI::the(); ui && FFI::hub_take_position_request(&ui->service(), id))
        ui->send<Messages::HubClient::GeolocationCancelPositionRequest>(id);
}

ErrorOr<Core::GeolocationProvider::WatchId, Core::GeolocationError> GeolocationProviderInUI::start_watching_position(SuccessCallback on_success, ErrorCallback on_error)
{
    if (auto* ui = ConnectionFromUI::the())
        return FFI::hub_start_position_watch(&ui->service(), FFI::take(Callbacks { move(on_success), move(on_error) }));
    return position_unavailable();
}

void GeolocationProviderInUI::stop_watching_position(WatchId id)
{
    if (auto* ui = ConnectionFromUI::the())
        FFI::hub_stop_position_watch(&ui->service(), id);
}

void GeolocationProviderInUI::did_change_authorization(Core::GeolocationAuthorization authorization)
{
    m_authorization = authorization;
    if (on_authorization_change)
        on_authorization_change();
}

// These discriminants are shared with the Rust IPC types.
static_assert(to_underlying(WebView::CaptureDevice::Microphone) == 0 && to_underlying(WebView::CaptureDevice::Camera) == 1);
static_assert(to_underlying(WebView::CaptureAuthorization::NotDetermined) == 0 && to_underlying(WebView::CaptureAuthorization::Authorized) == 1 && to_underlying(WebView::CaptureAuthorization::Denied) == 2);

void FFI::hub_ensure_capture_authorizer()
{
    Application::the().capture_authorizer();
}

WebView::CaptureAuthorization CaptureAuthorizerInUI::authorization(WebView::CaptureDevice device) const
{
    return FFI::hub_capture_authorization(&Application::the().browser(), device);
}

using CaptureCompletion = Function<void(WebView::CaptureAuthorization)>;

void CaptureAuthorizerInUI::request_authorization(WebView::CaptureDevice device, CaptureCompletion on_complete)
{
    auto* ui = ConnectionFromUI::the();
    if (!ui)
        return on_complete(authorization(device));
    auto generation = FFI::hub_request_capture_authorization(&ui->service(), device, FFI::take(move(on_complete)));
    if (!generation)
        return;
    FFI::async_capture_request_authorization(ui->service(), device, [device, generation](auto reply) {
        if (auto* ui = ConnectionFromUI::the())
            FFI::hub_finish_capture_authorization(&ui->service(), device, generation, reply.value_or(WebView::CaptureAuthorization::Denied));
    });
}

void FFI::hub_complete_capture_request(void* callback, WebView::CaptureAuthorization authorization)
{
    (*static_cast<CaptureCompletion*>(callback))(authorization);
}

void DefaultBrowserInUI::make_default(Function<void(WebView::MakeDefaultBrowserResult const&)> on_complete)
{
    auto* ui = ConnectionFromUI::the();
    if (!ui)
        return on_complete({ .failed = true, .system_message = {} });
    m_waiting.append(move(on_complete));
    if (m_waiting.size() > 1)
        return;
    FFI::async_default_browser_make_default(ui->service(), m_prompt.track([this](IPC::ReplyOr<WebView::MakeDefaultBrowserResult> reply) {
        auto waiting = move(m_waiting);
        for (auto& complete : waiting)
            complete(reply.value_or({ .failed = true, .system_message = {} }));
    }));
}

static GamepadSourceInUI* s_gamepad_source = nullptr;

GamepadSourceInUI::GamepadSourceInUI()
{
    s_gamepad_source = this;
}

GamepadSourceInUI::~GamepadSourceInUI()
{
    s_gamepad_source = nullptr;
}

GamepadSourceInUI* GamepadSourceInUI::the()
{
    return s_gamepad_source;
}

bool GamepadSourceInUI::start()
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::GamepadStart>(WebView::Application::web_content_options().is_test_mode == WebView::IsTestMode::Yes);
    return true;
}

void GamepadSourceInUI::set_polling(bool polling)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::GamepadSetPolling>(polling);
}

void GamepadSourceInUI::rumble(Web::Gamepad::GamepadHandle handle, u16 low_frequency_magnitude, u16 high_frequency_magnitude, u32 duration_ms)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::GamepadRumble>(handle, low_frequency_magnitude, high_frequency_magnitude, duration_ms);
}

void GamepadSourceInUI::rumble_triggers(Web::Gamepad::GamepadHandle handle, u16 left_magnitude, u16 right_magnitude, u32 duration_ms)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::GamepadRumbleTriggers>(handle, left_magnitude, right_magnitude, duration_ms);
}

static TranslatorInUI* s_translator = nullptr;

TranslatorInUI::TranslatorInUI()
{
    s_translator = this;
}

TranslatorInUI::~TranslatorInUI()
{
    s_translator = nullptr;
}

TranslatorInUI* TranslatorInUI::the()
{
    return s_translator;
}

void TranslatorInUI::detect_language(Web::TranslationLanguageSample const& sample, Function<void(Optional<String>)> on_complete)
{
    auto* ui = ConnectionFromUI::the();
    if (!ui)
        return on_complete({});
    FFI::async_translator_detect_language(ui->service(), sample, [on_complete = move(on_complete)](IPC::ReplyOr<Optional<String>> reply) {
        on_complete(reply.is_error() ? Optional<String> {} : reply.release_value());
    });
}

void TranslatorInUI::target_languages(String const& source_language, Vector<String> const& candidates, Function<void(Vector<TargetLanguage>)> on_complete)
{
    auto* ui = ConnectionFromUI::the();
    if (!ui)
        return on_complete({});
    FFI::async_translator_target_languages(ui->service(), source_language, candidates, [on_complete = move(on_complete)](IPC::ReplyOr<Vector<WebView::Translator::TargetLanguage>> reply) {
        on_complete(reply.is_error() ? Vector<WebView::Translator::TargetLanguage> {} : reply.release_value());
    });
}

WebView::Translator::SessionId TranslatorInUI::create_session(String const& source_language, String const& target_language, bool prefer_higher_quality)
{
    auto session_id = FFI::hub_create_translation_session_id(&Application::the().browser());
    m_sessions.set(session_id, make<IPC::ReplyScope>());
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::TranslatorCreateSession>(session_id, source_language, target_language, prefer_higher_quality);
    return session_id;
}

void TranslatorInUI::choose_session_model_again(SessionId session_id, bool prefer_higher_quality)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::TranslatorChooseSessionModelAgain>(session_id, prefer_higher_quality);
}

void TranslatorInUI::close_session(SessionId session_id)
{
    m_sessions.remove(session_id);
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::TranslatorCloseSession>(session_id);
}

void TranslatorInUI::translate(SessionId session_id, Web::TranslationUnit unit, Function<void(Optional<Vector<Web::TranslationRun>>)> on_complete)
{
    auto* ui = ConnectionFromUI::the();
    if (!ui)
        return on_complete({});
    auto session = m_sessions.get(session_id);
    if (!session.has_value())
        return;
    FFI::async_translator_translate(ui->service(), session_id, unit, (*session)->track([on_complete = move(on_complete)](IPC::ReplyOr<Optional<Vector<Web::TranslationRun>>> reply) {
        on_complete(reply.is_error() ? Optional<Vector<Web::TranslationRun>> {} : reply.release_value());
    }));
}

void TranslatorInUI::open_language_download_settings()
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::TranslatorOpenLanguageDownloadSettings>();
}

SpellCheckerInUI::SpellCheckerInUI(bool learns_for_every_tag, bool can_suggest)
    : m_learns_for_every_tag(learns_for_every_tag)
    , m_can_suggest(can_suggest)
{
}

WebView::SpellChecker::DocumentTag SpellCheckerInUI::create_document_tag()
{
    return FFI::hub_create_document_tag(&Application::the().browser());
}

void SpellCheckerInUI::close_document_tag(DocumentTag tag)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::SpellCheckerCloseDocument>(tag);
}

void SpellCheckerInUI::check(DocumentTag tag, Utf16String const& text, Function<void(Vector<Web::SpellingError>)> on_complete)
{
    auto* ui = ConnectionFromUI::the();
    if (!ui)
        return on_complete({});
    FFI::async_spell_checker_check(ui->service(), tag, text, [on_complete = move(on_complete)](IPC::ReplyOr<Vector<Web::SpellingError>> reply) {
        on_complete(reply.is_error() ? Vector<Web::SpellingError> {} : reply.release_value());
    });
}

void SpellCheckerInUI::guesses(DocumentTag tag, Utf16String const& word, Function<void(Vector<Utf16String>)> on_complete)
{
    auto* ui = ConnectionFromUI::the();
    if (!ui)
        return on_complete({});
    FFI::async_spell_checker_guesses(ui->service(), tag, word, [on_complete = move(on_complete)](IPC::ReplyOr<Vector<Utf16String>> reply) {
        on_complete(reply.is_error() ? Vector<Utf16String> {} : reply.release_value());
    });
}

void SpellCheckerInUI::ignore(DocumentTag tag, Utf16String const& word)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::SpellCheckerIgnore>(tag, word);
}

void SpellCheckerInUI::learn(DocumentTag tag, Utf16String const& word)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::SpellCheckerLearn>(tag, word);
}

void SpellCheckerInUI::suggest(DocumentTag tag, Utf16String const& text, u32 caret_offset, Function<void(Optional<Web::WritingSuggestion>)> on_complete)
{
    auto* ui = ConnectionFromUI::the();
    if (!ui)
        return on_complete({});
    FFI::async_spell_checker_suggest(ui->service(), tag, text, caret_offset, [on_complete = move(on_complete)](IPC::ReplyOr<Optional<Web::WritingSuggestion>> reply) {
        on_complete(reply.is_error() ? Optional<Web::WritingSuggestion> {} : reply.release_value());
    });
}

void SpellCheckerInUI::find_text_replacement(DocumentTag tag, Utf16String const& text, Function<void(Optional<Web::TextReplacement>)> on_complete)
{
    auto* ui = ConnectionFromUI::the();
    if (!ui)
        return on_complete({});
    FFI::async_spell_checker_find_text_replacement(ui->service(), tag, text, [on_complete = move(on_complete)](IPC::ReplyOr<Optional<Web::TextReplacement>> reply) {
        on_complete(reply.is_error() ? Optional<Web::TextReplacement> {} : reply.release_value());
    });
}

ExternalURLHandlerInUI::ExternalURLHandlerInUI(u64 handler_id, String application_name, bool is_ladybird)
    : ExternalURLHandler(move(application_name), is_ladybird)
    , m_handler_id(handler_id)
{
}

ExternalURLHandlerInUI::~ExternalURLHandlerInUI()
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::ExternalUrlReleaseHandler>(m_handler_id);
}

void ExternalURLHandlerInUI::launch(URL::URL const& url, LaunchCallback callback) const
{
    Application::the().launch_external_url(m_handler_id, url, move(callback));
}

}
