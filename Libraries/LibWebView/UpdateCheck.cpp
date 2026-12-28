/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonObject.h>
#include <LibCore/BrowserVersion.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibHTTP/HeaderList.h>
#include <LibRequests/NetworkError.h>
#include <LibRequests/Request.h>
#include <LibRequests/RequestClient.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/Loader/UserAgent.h>
#include <LibWebView/Application.h>
#include <LibWebView/Settings.h>
#include <LibWebView/SystemDescriptionFFI.h>
#include <LibWebView/UpdateCheck.h>
#include <LibWebView/Utilities.h>

#if defined(AK_OS_WINDOWS) && defined(LADYBIRD_HAS_UPDATE_CHECK)
#    include <AK/Windows.h>
#endif

namespace WebView {

#if defined(LADYBIRD_HAS_UPDATE_CHECK)

static constexpr size_t maximum_feed_size = 4 * MiB;
static constexpr auto request_timeout = AK::Duration::from_seconds(30);

// A timer waits at most this long, and then works out again how long until the next check is due.
static constexpr auto longest_timer_wait = AK::Duration::from_seconds(24 * 60 * 60);

// Restarting Ladybird soon after a check does not check again.
static constexpr auto shortest_wait_before_check_at_start = AK::Duration::from_seconds(5 * 60);

static_assert(to_underlying(UpdateCheckTrigger::Debug) == to_underlying(FFI::UpdateCheckTrigger::Debug));
static_assert(to_underlying(UpdateCheckResult::Kind::NewerThanReleases) == to_underlying(FFI::UpdateCheckResultKind::NewerThanReleases));
static_assert(to_underlying(UpdateCheckResult::Kind::Failed) == to_underlying(FFI::UpdateCheckResultKind::Failed));

static constexpr i64 STATE_VERSION = 1;
static constexpr auto VERSION_KEY = "version"sv;
static constexpr auto FIRST_START_KEY = "firstStart"sv;
static constexpr auto LAST_CHECK_KEY = "lastCheck"sv;
static constexpr auto SKIPPED_VERSION_KEY = "skippedVersion"sv;

#endif

#if defined(AK_OS_WINDOWS) && defined(LADYBIRD_HAS_UPDATE_CHECK)
// GetVersionEx reports an older version of Windows to an application that does not declare in its manifest that it
// supports the newer one. RtlGetVersion always reports the version that runs.
static Optional<String> current_windows_version()
{
    using RtlGetVersionFunction = NTSTATUS(WINAPI*)(PRTL_OSVERSIONINFOW);

    auto* ntdll = GetModuleHandleW(L"ntdll.dll");
    if (!ntdll)
        return {};
#    pragma clang diagnostic push
#    pragma clang diagnostic ignored "-Wcast-function-type-mismatch"
    auto rtl_get_version = reinterpret_cast<RtlGetVersionFunction>(GetProcAddress(ntdll, "RtlGetVersion"));
#    pragma clang diagnostic pop
    if (!rtl_get_version)
        return {};

    RTL_OSVERSIONINFOW info {};
    info.dwOSVersionInfoSize = sizeof(info);
    if (rtl_get_version(&info) != STATUS_SUCCESS)
        return {};
    return MUST(String::formatted("{}.{}.{}", info.dwMajorVersion, info.dwMinorVersion, info.dwBuildNumber));
}
#endif

#if defined(LADYBIRD_HAS_UPDATE_CHECK)

AK::Duration time_until_next_update_check(UnixDateTime last_check, UnixDateTime now, AK::Duration interval)
{
    auto elapsed = now - last_check;
    if (elapsed < AK::Duration::zero() || elapsed >= interval)
        return AK::Duration::zero();
    return interval - elapsed;
}

String release_page_url(StringView version)
{
    String url;
    FFI::webview_release_page_url(ffi_bytes(version), &url, set_string);
    return url;
}

static AK::Duration update_check_interval()
{
    auto minutes = Application::settings().config_variable_as_integer<u32>(ConfigVariableID::UpdateCheckInterval);
    return AK::Duration::from_seconds(static_cast<i64>(minutes) * 60);
}

UpdateChecker::UpdateChecker(ByteString state_path)
    : m_state_path(move(state_path))
{
}

UpdateChecker::~UpdateChecker()
{
    if (auto request = move(m_request))
        request->stop();
}

UpdateChecker::State UpdateChecker::read_state() const
{
    auto json = read_json_file(m_state_path);
    if (json.is_error() || json.value().get_integer<i64>(VERSION_KEY) != STATE_VERSION)
        return {};

    State state;
    if (auto first_start = json.value().get_integer<i64>(FIRST_START_KEY); first_start.has_value())
        state.first_start = UnixDateTime::from_milliseconds_since_epoch(*first_start);
    if (auto last_check = json.value().get_integer<i64>(LAST_CHECK_KEY); last_check.has_value())
        state.last_check = UnixDateTime::from_milliseconds_since_epoch(*last_check);
    if (auto skipped_version = json.value().get_string(SKIPPED_VERSION_KEY); skipped_version.has_value())
        state.skipped_version = *skipped_version;
    return state;
}

void UpdateChecker::write_state(State const& state) const
{
    JsonObject json;
    json.set(VERSION_KEY, STATE_VERSION);
    if (state.first_start.has_value())
        json.set(FIRST_START_KEY, state.first_start->milliseconds_since_epoch());
    if (state.last_check.has_value())
        json.set(LAST_CHECK_KEY, state.last_check->milliseconds_since_epoch());
    if (state.skipped_version.has_value())
        json.set(SKIPPED_VERSION_KEY, *state.skipped_version);
    if (auto result = write_json_file(m_state_path, json); result.is_error())
        warnln("Unable to save the state of update checks: {}", result.error());
}

// The last check is kept here as well, so that one that could not be saved still counts. Once a check took place here,
// a saved check that lies ahead of now comes from a clock that was turned back, and a state file that cannot be written
// would otherwise keep making every check due at once.
Optional<UnixDateTime> UpdateChecker::last_check() const
{
    auto saved = read_state().last_check;
    if (!m_last_check.has_value())
        return saved;
    if (!saved.has_value() || *saved > UnixDateTime::now())
        return m_last_check;
    return max(*saved, *m_last_check);
}

// A first start waits for the interval as a check does, so that nothing is fetched before the user could turn checks off.
// Once a check took place here, it alone counts, as the state file may still hold a first start that it could not drop.
UnixDateTime UpdateChecker::next_check_waits_from() const
{
    auto epoch = UnixDateTime::epoch();
    if (m_last_check.has_value())
        return last_check().value_or(epoch);
    auto first_start = max(read_state().first_start.value_or(epoch), m_first_start.value_or(epoch));
    return max(last_check().value_or(epoch), first_start);
}

void UpdateChecker::start()
{
    if (!BROWSER_IS_RELEASE_BUILD)
        return;
    m_started = true;

    if (auto state = read_state(); !state.first_start.has_value() && !state.last_check.has_value()) {
        state.first_start = m_first_start = UnixDateTime::now();
        write_state(state);
        schedule();
        return;
    }

    // Every start after the first checks right away, so that a security release is noticed as soon as Ladybird starts
    // instead of up to an interval later.
    auto previous_check = last_check();
    auto recently_checked = previous_check.has_value()
        && time_until_next_update_check(*previous_check, UnixDateTime::now(), min(update_check_interval(), shortest_wait_before_check_at_start)) > AK::Duration::zero();
    if (!recently_checked && Application::settings().automatic_update_checks_allowed())
        check(UpdateCheckTrigger::Automatic);
    else
        schedule();
}

void UpdateChecker::settings_changed()
{
    if (m_started)
        schedule();
}

void UpdateChecker::schedule()
{
    if (m_timer)
        m_timer->stop();
    if (!m_started || !Application::settings().automatic_update_checks_allowed())
        return;

    auto wait = min(time_until_next_update_check(next_check_waits_from(), UnixDateTime::now(), update_check_interval()), longest_timer_wait);

    m_timer = Core::Timer::create_single_shot(wait, [weak_this = make_weak_ptr()] {
        if (weak_this)
            weak_this->check_if_due();
    });
    m_timer->start();
}

void UpdateChecker::check_if_due()
{
    if (!m_started || !Application::settings().automatic_update_checks_allowed())
        return;

    // Another instance of Ladybird may have checked meanwhile.
    if (time_until_next_update_check(next_check_waits_from(), UnixDateTime::now(), update_check_interval()) > AK::Duration::zero()) {
        schedule();
        return;
    }
    check(UpdateCheckTrigger::Automatic);
}

void UpdateChecker::check(UpdateCheckTrigger trigger)
{
    if (trigger == UpdateCheckTrigger::UserInitiated && !BROWSER_IS_RELEASE_BUILD) {
        if (on_result)
            on_result({ .kind = UpdateCheckResult::Kind::DevelopmentBuild, .update = {} }, trigger);
        return;
    }

    if (!m_waiting_triggers.contains_slow(trigger))
        m_waiting_triggers.append(trigger);
    if (m_request)
        return;

    m_check_started = UnixDateTime::now();
    auto client = Application::request_server_client();
    if (client.is_error()) {
        finish(client.release_error());
        return;
    }

    Optional<String> windows_version;
#    if defined(AK_OS_WINDOWS)
    windows_version = current_windows_version();
#    endif
    Optional<i64> previous_check;
    if (auto last = last_check(); last.has_value())
        previous_check = last->seconds_since_epoch();
    ByteString update_check_header;
    FFI::webview_update_check_header(&SystemDescriptionFacts {}.ffi(), ffi_bytes(windows_version.value_or({})), ffi_bytes(BROWSER_VERSION ""sv), BROWSER_IS_RELEASE_BUILD,
        previous_check.has_value() ? &previous_check.value() : nullptr, m_check_started.seconds_since_epoch(), &update_check_header, set_byte_string);

    auto headers = HTTP::HeaderList::create();
    headers->set({ "User-Agent"sv, Web::default_user_agent });
    headers->set({ "Ladybird-Update-Check"sv, move(update_check_header) });
    m_request = client.value()->start_request("GET"sv, URL::Parser::basic_parse(RELEASES_FEED_URL).release_value(), {}, *headers, {},
        HTTP::CacheMode::NoStore, HTTP::Cookie::IncludeCredentials::No);
    if (!m_request) {
        finish(Error::from_string_literal("Unable to start the request for releases.json"));
        return;
    }

    m_timeout = Core::Timer::create_single_shot(request_timeout, [weak_this = make_weak_ptr()] {
        if (weak_this && weak_this->m_request)
            weak_this->stop_request(Error::from_string_literal("The request for releases.json timed out"));
    });
    m_timeout->start();

    // The body is taken as it arrives, so that one larger than any releases.json stops the request before it grows any
    // further.
    m_payload.clear();
    m_request->set_unbuffered_request_callbacks(
        [weak_this = make_weak_ptr()](NonnullRefPtr<HTTP::HeaderList>, Optional<u32> response_code, Optional<String> const&, Requests::CacheState) {
            if (!weak_this || !weak_this->m_request)
                return;
            if (!response_code.has_value() || *response_code < 200 || *response_code >= 300) {
                warnln("Unable to check for updates: received HTTP status {}", response_code.value_or(0));
                weak_this->stop_request(Error::from_string_literal("The server did not send releases.json"));
            }
        },
        [weak_this = make_weak_ptr()](Requests::ResponseData data) {
            if (weak_this)
                weak_this->receive(data.bytes());
        },
        [weak_this = make_weak_ptr()](Core::ImmutableBytes data) {
            if (weak_this)
                weak_this->receive(data.bytes());
        },
        [weak_this = make_weak_ptr()](u64, Requests::RequestTimingInfo const&, Optional<Requests::NetworkError> network_error) {
            if (!weak_this || !weak_this->m_request)
                return;

            // A request cannot be destroyed from inside its own callback.
            Core::deferred_invoke([request = move(weak_this->m_request)] { });

            auto payload = move(weak_this->m_payload);
            if (network_error.has_value()) {
                warnln("Unable to check for updates: {}", Requests::network_error_to_string(*network_error));
                weak_this->finish(Error::from_string_literal("The request for releases.json failed"));
            } else {
                weak_this->finish(StringView { payload.bytes() });
            }
        });
}

void UpdateChecker::receive(ReadonlyBytes data)
{
    if (!m_request)
        return;
    if (data.size() > maximum_feed_size - m_payload.size()) {
        stop_request(Error::from_string_literal("releases.json is too large"));
        return;
    }
    if (auto result = m_payload.try_append(data); result.is_error())
        stop_request(result.release_error());
}

void UpdateChecker::stop_request(Error error)
{
    if (auto request = move(m_request)) {
        request->stop();

        // A request cannot be destroyed from inside its own callback.
        Core::deferred_invoke([request = move(request)] { });
    }
    m_payload.clear();
    finish(move(error));
}

void UpdateChecker::finish(ErrorOr<StringView> payload)
{
    if (m_timeout)
        m_timeout->stop();
    m_timeout = nullptr;
    auto triggers = move(m_waiting_triggers);

    if (payload.is_error())
        warnln("Unable to check for updates: {}", payload.error());

    // A check that failed is tried again once the interval has passed, like one that succeeded. A check took place when
    // it started, as that is when it counted the installation. Later checks wait from it alone, as a first start that the
    // clock was turned back past would otherwise make every check due at once.
    if (BROWSER_IS_RELEASE_BUILD) {
        auto state = read_state();
        state.first_start = m_first_start = {};
        state.last_check = m_last_check = m_check_started;
        write_state(state);
    }

    struct Report {
        UpdateCheckResult result;
        UpdateCheckTrigger trigger;
    };
    Vector<Report> reports;
    auto succeeded = false;
    if (!payload.is_error()) {
        Vector<FFI::UpdateCheckTrigger> ffi_triggers;
        for (auto trigger : triggers)
            ffi_triggers.append(static_cast<FFI::UpdateCheckTrigger>(trigger));
        succeeded = FFI::webview_update_check_results(
            ffi_bytes(payload.value()), &SystemDescriptionFacts {}.ffi(), ffi_bytes(BROWSER_VERSION ""sv), ffi_bytes(read_state().skipped_version.value_or({})),
            ffi_triggers.data(), ffi_triggers.size(), &reports,
            [](void* context, FFI::UpdateCheckResultKind kind, FFI::FfiAvailableUpdate const* update, FFI::UpdateCheckTrigger trigger) {
                UpdateCheckResult result { .kind = static_cast<UpdateCheckResult::Kind>(kind), .update = {} };
                if (update) {
                    result.update = AvailableUpdate {
                        .version = MUST(String::from_utf8(string_view(update->version))),
                        .release_notes = URL::Parser::basic_parse(string_view(update->release_notes)),
                        .install_method = static_cast<InstallMethod>(update->install_method),
                        .artifact = {},
                    };
                    if (auto const* artifact = update->artifact) {
                        result.update->artifact = ReleaseArtifact {
                            .name = MUST(String::from_utf8(string_view(artifact->name))),
                            .url = URL::Parser::basic_parse(string_view(artifact->url)).release_value(),
                            .size = artifact->size,
                            .sha256 = string_view(artifact->sha256),
                        };
                    }
                }
                static_cast<Vector<Report>*>(context)->append({ move(result), static_cast<UpdateCheckTrigger>(trigger) });
            },
            [](void*, FFI::FfiBytes error) { warnln("Unable to check for updates: {}", string_view(error)); });
    }
    if (!succeeded) {
        for (auto trigger : triggers) {
            if (trigger != UpdateCheckTrigger::Automatic)
                reports.append({ {}, trigger });
        }
    }
    for (auto const& [result, trigger] : reports) {
        if (on_result)
            on_result(result, trigger);
    }
    schedule();
}

void UpdateChecker::skip_version(String const& version)
{
    auto state = read_state();
    state.skipped_version = version;
    write_state(state);
}

#endif

}
