/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <Hub/Application.h>
#include <Hub/ConnectionFromUI.h>
#include <Hub/Proxies.h>
#include <LibWebView/Application.h>

namespace Hub {

static HashMap<u64, PictureInPictureWindowInUI*> s_picture_in_picture_windows;

PictureInPictureWindowInUI::PictureInPictureWindowInUI(View& view, u64 owner_view_id, Gfx::IntSize video_size, Gfx::IntSize initial_size)
    : m_view(view)
    , m_view_id(view.view_id())
    , m_size(initial_size)
{
    s_picture_in_picture_windows.set(m_view_id, this);
    report_page_close_of(view);
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::PipOpen>(m_view_id, owner_view_id, video_size);
}

PictureInPictureWindowInUI::~PictureInPictureWindowInUI()
{
    s_picture_in_picture_windows.remove(m_view_id);
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::PipClose>(m_view_id);
}

PictureInPictureWindowInUI* PictureInPictureWindowInUI::find(u64 view_id)
{
    return s_picture_in_picture_windows.get(view_id).value_or(nullptr);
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
}

GeolocationProviderInUI* GeolocationProviderInUI::the()
{
    return s_geolocation_provider;
}

ErrorOr<Core::GeolocationProvider::RequestId, Core::GeolocationError> GeolocationProviderInUI::request_current_position(SuccessCallback on_success, ErrorCallback on_error)
{
    auto id = m_next_id++;
    m_clients.set(id, make_ref_counted<Client>(Kind::CurrentPosition, move(on_success), move(on_error)));
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::GeolocationRequestPosition>(id);
    return id;
}

void GeolocationProviderInUI::cancel_current_position_request(RequestId id)
{
    if (!m_clients.remove(id))
        return;
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::GeolocationCancelPositionRequest>(id);
}

ErrorOr<Core::GeolocationProvider::WatchId, Core::GeolocationError> GeolocationProviderInUI::start_watching_position(SuccessCallback on_success, ErrorCallback on_error)
{
    auto id = m_next_id++;
    m_clients.set(id, make_ref_counted<Client>(Kind::Watch, move(on_success), move(on_error)));
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::GeolocationStartWatching>(id);
    return id;
}

void GeolocationProviderInUI::stop_watching_position(WatchId id)
{
    if (!m_clients.remove(id))
        return;
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::GeolocationStopWatching>(id);
}

void GeolocationProviderInUI::did_receive_position(u64 id, Core::GeolocationCoordinates coordinates)
{
    RefPtr<Client> client = m_clients.get(id).value_or(nullptr);
    if (!client)
        return;
    if (client->kind == Kind::CurrentPosition)
        m_clients.remove(id);
    client->on_success(move(coordinates));
}

void GeolocationProviderInUI::did_receive_error(u64 id, Core::GeolocationError error)
{
    RefPtr<Client> client = m_clients.get(id).value_or(nullptr);
    if (!client)
        return;
    if (client->kind == Kind::CurrentPosition)
        m_clients.remove(id);
    client->on_error(move(error));
}

void GeolocationProviderInUI::did_change_authorization(Core::GeolocationAuthorization authorization)
{
    m_authorization = authorization;
    if (on_authorization_change)
        on_authorization_change();
}

static CaptureAuthorizerInUI* s_capture_authorizer = nullptr;

CaptureAuthorizerInUI::CaptureAuthorizerInUI(WebView::CaptureAuthorization microphone, WebView::CaptureAuthorization camera)
    : m_microphone({ .authorization = microphone })
    , m_camera({ .authorization = camera })
{
    s_capture_authorizer = this;
}

CaptureAuthorizerInUI::~CaptureAuthorizerInUI()
{
    s_capture_authorizer = nullptr;
}

CaptureAuthorizerInUI* CaptureAuthorizerInUI::the()
{
    return s_capture_authorizer;
}

CaptureAuthorizerInUI::Device& CaptureAuthorizerInUI::device(WebView::CaptureDevice device)
{
    return const_cast<Device&>(const_cast<CaptureAuthorizerInUI const&>(*this).device(device));
}

CaptureAuthorizerInUI::Device const& CaptureAuthorizerInUI::device(WebView::CaptureDevice device) const
{
    switch (device) {
    case WebView::CaptureDevice::Microphone:
        return m_microphone;
    case WebView::CaptureDevice::Camera:
        return m_camera;
    }
    VERIFY_NOT_REACHED();
}

void CaptureAuthorizerInUI::request_authorization(WebView::CaptureDevice device, Function<void(WebView::CaptureAuthorization)> on_complete)
{
    // NB: With no UI to ask, nothing would ever answer, and every later request would wait behind this one.
    auto* ui = ConnectionFromUI::the();
    if (!ui) {
        on_complete(authorization(device));
        return;
    }

    // Requests made while the system is asking share its answer.
    auto& pending_requests = this->device(device).pending_requests;
    pending_requests.append(move(on_complete));
    if (pending_requests.size() > 1)
        return;
    ui->send<Messages::HubClient::CaptureRequestAuthorization>(device);
}

void CaptureAuthorizerInUI::did_change_authorization(WebView::CaptureDevice device, WebView::CaptureAuthorization authorization)
{
    auto& changed = this->device(device);
    changed.authorization = authorization;
    if (authorization == WebView::CaptureAuthorization::NotDetermined)
        return;
    auto pending_requests = move(changed.pending_requests);
    for (auto& on_complete : pending_requests)
        on_complete(authorization);
}

static DefaultBrowserInUI* s_default_browser = nullptr;

DefaultBrowserInUI::DefaultBrowserInUI()
{
    s_default_browser = this;
}

DefaultBrowserInUI::~DefaultBrowserInUI()
{
    s_default_browser = nullptr;
}

DefaultBrowserInUI* DefaultBrowserInUI::the()
{
    return s_default_browser;
}

void DefaultBrowserInUI::make_default(Function<void(WebView::MakeDefaultBrowserResult const&)> on_complete)
{
    // With no UI to ask, nothing would ever answer, and every later request would wait behind this one.
    auto* ui = ConnectionFromUI::the();
    if (!ui) {
        on_complete({ .failed = true, .system_message = {} });
        return;
    }

    // Requests made while the system is asking share its answer.
    m_pending_requests.append(move(on_complete));
    if (m_pending_requests.size() > 1)
        return;
    ui->send<Messages::HubClient::DefaultBrowserMakeDefault>();
}

void DefaultBrowserInUI::did_make_default(WebView::MakeDefaultBrowserResult const& result)
{
    auto pending_requests = move(m_pending_requests);
    for (auto& on_complete : pending_requests)
        on_complete(result);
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
    auto request_id = m_next_request_id++;
    m_pending_detections.set(request_id, move(on_complete));
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::TranslatorDetectLanguage>(request_id, sample);
}

void TranslatorInUI::did_detect_language(u64 request_id, Optional<String> language)
{
    if (auto on_complete = m_pending_detections.take(request_id); on_complete.has_value())
        (*on_complete)(move(language));
}

void TranslatorInUI::target_languages(String const& source_language, Vector<String> const& candidates, Function<void(Vector<TargetLanguage>)> on_complete)
{
    auto request_id = m_next_request_id++;
    m_pending_target_languages.set(request_id, move(on_complete));
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::TranslatorTargetLanguages>(request_id, source_language, candidates);
}

void TranslatorInUI::did_get_target_languages(u64 request_id, Vector<TargetLanguage> target_languages)
{
    if (auto on_complete = m_pending_target_languages.take(request_id); on_complete.has_value())
        (*on_complete)(move(target_languages));
}

// NB: The Hub never waits for the UI, so it picks the session's ID itself.
WebView::Translator::SessionId TranslatorInUI::create_session(String const& source_language, String const& target_language, bool prefer_higher_quality)
{
    auto session_id = m_next_session_id++;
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
    m_pending_translations.remove_all_matching([&](auto, auto const& translation) {
        return translation.session_id == session_id;
    });
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::TranslatorCloseSession>(session_id);
}

void TranslatorInUI::translate(SessionId session_id, Web::TranslationUnit unit, Function<void(Optional<Vector<Web::TranslationRun>>)> on_complete)
{
    auto request_id = m_next_request_id++;
    m_pending_translations.set(request_id, { session_id, move(on_complete) });
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::TranslatorTranslate>(request_id, session_id, unit);
}

void TranslatorInUI::did_translate(u64 request_id, Optional<Vector<Web::TranslationRun>> runs)
{
    if (auto translation = m_pending_translations.take(request_id); translation.has_value())
        translation->on_complete(move(runs));
}

void TranslatorInUI::open_language_download_settings()
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::TranslatorOpenLanguageDownloadSettings>();
}

static SpellCheckerInUI* s_spell_checker = nullptr;

SpellCheckerInUI::SpellCheckerInUI(bool learns_for_every_tag, bool can_suggest)
    : m_learns_for_every_tag(learns_for_every_tag)
    , m_can_suggest(can_suggest)
{
    s_spell_checker = this;
}

SpellCheckerInUI::~SpellCheckerInUI()
{
    s_spell_checker = nullptr;
}

SpellCheckerInUI* SpellCheckerInUI::the()
{
    return s_spell_checker;
}

// NB: The Hub never waits for the UI, so it picks the document's tag itself. The UI makes its own tag on first use.
WebView::SpellChecker::DocumentTag SpellCheckerInUI::create_document_tag()
{
    return m_next_document_tag++;
}

void SpellCheckerInUI::close_document_tag(DocumentTag tag)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::SpellCheckerCloseDocument>(tag);
}

void SpellCheckerInUI::check(DocumentTag tag, Utf16String const& text, Function<void(Vector<Web::SpellingError>)> on_complete)
{
    auto request_id = m_next_request_id++;
    m_pending_checks.set(request_id, move(on_complete));
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::SpellCheckerCheck>(request_id, tag, text);
}

void SpellCheckerInUI::did_check(u64 request_id, Vector<Web::SpellingError> errors)
{
    if (auto on_complete = m_pending_checks.take(request_id); on_complete.has_value())
        (*on_complete)(move(errors));
}

void SpellCheckerInUI::guesses(DocumentTag tag, Utf16String const& word, Function<void(Vector<Utf16String>)> on_complete)
{
    auto request_id = m_next_request_id++;
    m_pending_guesses.set(request_id, move(on_complete));
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::SpellCheckerGuesses>(request_id, tag, word);
}

void SpellCheckerInUI::did_guess(u64 request_id, Vector<Utf16String> guesses)
{
    if (auto on_complete = m_pending_guesses.take(request_id); on_complete.has_value())
        (*on_complete)(move(guesses));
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
    auto request_id = m_next_request_id++;
    m_pending_suggestions.set(request_id, move(on_complete));
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::SpellCheckerSuggest>(request_id, tag, text, caret_offset);
}

void SpellCheckerInUI::did_suggest(u64 request_id, Optional<Web::WritingSuggestion> suggestion)
{
    if (auto on_complete = m_pending_suggestions.take(request_id); on_complete.has_value())
        (*on_complete)(move(suggestion));
}

void SpellCheckerInUI::find_text_replacement(DocumentTag tag, Utf16String const& text, Function<void(Optional<Web::TextReplacement>)> on_complete)
{
    auto request_id = m_next_request_id++;
    m_pending_text_replacements.set(request_id, move(on_complete));
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::SpellCheckerFindTextReplacement>(request_id, tag, text);
}

void SpellCheckerInUI::did_find_text_replacement(u64 request_id, Optional<Web::TextReplacement> replacement)
{
    if (auto on_complete = m_pending_text_replacements.take(request_id); on_complete.has_value())
        (*on_complete)(move(replacement));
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
