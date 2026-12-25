/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/Environment.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Platform/ThreadQoS.h>
#include <LibCore/Timer.h>
#include <LibHTTP/HeaderList.h>
#include <LibThreading/Thread.h>
#include <LibURL/Parser.h>
#include <LibWebView/ReportFFI.h>
#include <LibWebView/ReportSubmission.h>

namespace WebView {

static constexpr auto default_endpoint = "https://reports.app.ladybird.org"sv;
static constexpr auto challenge_path = "/api/v1/challenges"sv;
static constexpr auto report_path = "/api/v1/reports"sv;
static constexpr int request_timeout_ms = 30'000;
static constexpr u32 retry_delay_ms = 3'000;

// A submission prepares its payload, solves the proof-of-work challenge off the main thread, and uploads the report.
// It can outlive whatever started it.
ReportSubmission::ReportSubmission() = default;

static ReportSubmission::PostFunction& s_post_function = *new ReportSubmission::PostFunction;

void ReportSubmission::set_post_function(PostFunction post_function)
{
    s_post_function = move(post_function);
}

// A submission of a payload prepared in advance sends that payload, so a retry of it keeps its submission ID.
NonnullRefPtr<ReportSubmission> ReportSubmission::create(Payload payload)
{
    auto submission = adopt_ref(*new ReportSubmission);
    submission->m_payload = move(payload);
    return submission;
}

ErrorOr<ReportSubmission::Payload, String> ReportSubmission::prepare()
{
    VERIFY_NOT_REACHED();
}

ReportSubmission::~ReportSubmission()
{
    cancel_post();
    m_proof_cancelled.store(true);
    if (m_proof_thread && m_proof_thread->needs_to_be_joined())
        (void)m_proof_thread->join();
}

void ReportSubmission::cancel_post()
{
    if (auto cancel_post = move(m_cancel_post))
        cancel_post();
}

// A submission keeps itself alive until it is sent or fails for good, so it outlives the review that started it.
void ReportSubmission::start()
{
    m_self_while_in_flight = *this;
    begin_attempt();
}

// A canceled submission stops wherever it is and reports nothing more. A report that reached the server before then may
// still be stored there.
void ReportSubmission::cancel()
{
    // Letting go of the submission can release the last reference to it.
    NonnullRefPtr protector = *this;

    on_progress = nullptr;
    on_prepared = nullptr;
    on_retry = nullptr;
    on_sent = nullptr;
    on_failed = nullptr;
    ++m_post_serial;

    m_proof_cancelled.store(true);
    if (m_retry_timer) {
        m_retry_timer->stop();
        m_retry_timer = nullptr;
    }
    if (m_request_timeout) {
        m_request_timeout->stop();
        m_request_timeout = nullptr;
    }
    cancel_post();
    m_self_while_in_flight = nullptr;

    did_finish();
}

void ReportSubmission::begin_attempt()
{
    if (on_progress)
        on_progress(Stage::Preparing);

    if (!m_payload.has_value()) {
        auto payload = prepare();
        if (payload.is_error()) {
            fail_preparation(payload.release_error());
            return;
        }
        m_payload = payload.release_value();
    }

    if (on_prepared)
        on_prepared(m_payload->manifest);
    request_challenge();
}

void ReportSubmission::fail_preparation(String reason)
{
    // Reporting the failure can release the last reference to this submission.
    NonnullRefPtr protector = *this;

    m_self_while_in_flight = nullptr;
    if (on_failed)
        on_failed(Failure::Preparation, move(reason));
    did_finish();
}

void ReportSubmission::request_challenge()
{
    if (on_progress)
        on_progress(Stage::RequestingChallenge);

    ByteString body;
    FFI::webview_report_challenge_request(ffi_bytes(m_payload->manifest), &body, set_byte_string);

    post(challenge_path, "requesting a challenge"sv, "application/json"sv, move(body), {},
        [this](ByteString response) {
            struct Challenge {
                ByteString token;
                u64 expected_work { 0 };
                Optional<String> error;
            } challenge;
            FFI::webview_report_read_challenge(
                ffi_bytes(response), &challenge,
                [](void* context, FFI::FfiBytes token, u64 expected_work) {
                    *static_cast<Challenge*>(context) = { string_view(token), expected_work, {} };
                },
                [](void* context, FFI::FfiBytes error) {
                    static_cast<Challenge*>(context)->error = MUST(String::from_utf8(string_view(error)));
                });
            if (challenge.error.has_value()) {
                fail(challenge.error.release_value(), ShouldRetry::No);
                return;
            }
            solve_proof(move(challenge.token), challenge.expected_work);
        });
}

void ReportSubmission::solve_proof(ByteString token, u64 expected_work)
{
    if (on_progress)
        on_progress(Stage::SolvingProof);

    // A previous attempt's search has already delivered its result.
    if (m_proof_thread && m_proof_thread->needs_to_be_joined())
        (void)m_proof_thread->join();

    // The server chooses the difficulty, so the search runs on its own thread, at the priority of work that the user
    // follows through a progress indicator. A submission on its way keeps itself alive, so quitting the browser does not
    // wait for the search, whose result only goes to the main thread's event loop while that loop is still there.
    m_proof_thread = Threading::Thread::construct("Report proof"sv,
        [weak_this = make_weak_ptr<ReportSubmission>(), &cancelled = m_proof_cancelled,
            main_thread_event_loop = Core::EventLoop::current_weak(), attempt = m_attempt, token = move(token),
            expected_work]() mutable -> intptr_t {
            u64 solution = 0;
            Optional<u64> nonce;
            if (FFI::webview_report_solve_challenge(
                    ffi_bytes(token), expected_work, &cancelled,
                    [](void* context) { return static_cast<Atomic<bool> const*>(context)->load(); }, &solution))
                nonce = solution;
            main_thread_event_loop->deferred_invoke(
                [weak_this = move(weak_this), attempt, token = move(token), nonce]() mutable {
                    auto self = weak_this.strong_ref();
                    if (!self || self->m_attempt != attempt || self->m_proof_cancelled.load())
                        return;
                    if (!nonce.has_value()) {
                        self->fail("Could not compute the report's proof of work."_string, ShouldRetry::No);
                        return;
                    }
                    self->send_report(ProofOfWork { move(token), *nonce });
                });
            return 0;
        });
    m_proof_thread->set_qos(Core::Platform::ThreadQoS::Utility);
    m_proof_thread->start();
}

void ReportSubmission::send_report(ProofOfWork proof)
{
    if (on_progress)
        on_progress(Stage::Sending);

    struct Form {
        ByteString content_type;
        ByteString body;
    } form;
    auto attachments = ffi_attachments(m_payload->attachments);
    FFI::webview_report_multipart_body(
        ffi_bytes(m_payload->manifest), attachments.data(), attachments.size(), &form,
        [](void* context, FFI::FfiBytes content_type, FFI::FfiBytes body) {
            *static_cast<Form*>(context) = { string_view(content_type), string_view(body) };
        });

    post(report_path, "sending the report"sv, form.content_type, move(form.body), move(proof), [this](ByteString response) {
        if (!FFI::webview_report_has_receipt(ffi_bytes(response))) {
            fail("Report server did not provide a receipt."_string, ShouldRetry::No);
            return;
        }
        finish();
    });
}

// A response outside the 2xx range fails this attempt, and the activity names what was going on in that message.
static Optional<URL::URL> report_server_url(StringView path)
{
    auto endpoint = Core::Environment::get("LADYBIRD_REPORTS_ENDPOINT"sv).value_or(default_endpoint);
    auto url = URL::Parser::basic_parse(MUST(String::formatted("{}{}{}", endpoint,
        endpoint.ends_with('/') ? ""sv : "/"sv, path.substring_view(1))));
    if (!url.has_value() || (url->scheme() != "https"sv && url->scheme() != "http"sv))
        return {};
    return url;
}

bool ReportSubmission::is_report_server_url(URL::URL const& url)
{
    for (auto path : { challenge_path, report_path }) {
        if (auto report_url = report_server_url(path); report_url.has_value() && *report_url == url)
            return true;
    }
    return false;
}

void ReportSubmission::post(StringView path, StringView activity, StringView content_type, ByteString body,
    Optional<ProofOfWork> proof, Function<void(ByteString)> on_success)
{
    auto url = report_server_url(path);
    if (!url.has_value()) {
        fail("Invalid report server configuration."_string, ShouldRetry::No);
        return;
    }

    auto headers = HTTP::HeaderList::create();
    headers->set({ "Content-Type"sv, ByteString { content_type } });
    if (proof.has_value()) {
        headers->set({ "X-Ladybird-Challenge"sv, proof->token });
        headers->set({ "X-Ladybird-Nonce"sv, ByteString::number(proof->nonce) });
    }

    // NB: The hook may answer before it returns, and that answer can end this submission or start a retry.
    NonnullRefPtr protector = *this;
    auto serial = ++m_post_serial;
    arm_request_timeout();
    auto cancel_post = s_post_function(*url, headers->headers(), move(body),
        [weak_this = make_weak_ptr<ReportSubmission>(), serial, activity = ByteString { activity },
            on_success = move(on_success)](PostResponse response) {
            auto self = weak_this.strong_ref();
            if (!self || self->m_post_serial != serial)
                return;
            self->m_cancel_post = nullptr;
            self->did_receive_response(activity, response.had_network_error, response.response_code,
                *HTTP::HeaderList::create(move(response.headers)), response.body.bytes(), on_success);
        });
    if (m_post_serial == serial && m_request_timeout)
        m_cancel_post = move(cancel_post);
}

void ReportSubmission::arm_request_timeout()
{
    m_request_timeout = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(request_timeout_ms),
        [weak_this = make_weak_ptr<ReportSubmission>()] {
            auto self = weak_this.strong_ref();
            if (!self)
                return;
            self->m_request_timeout = nullptr;
            ++self->m_post_serial;
            self->cancel_post();
            self->fail("The report server did not respond in time."_string, ShouldRetry::Yes);
        });
    m_request_timeout->start();
}

void ReportSubmission::did_receive_response(StringView activity, bool had_network_error, Optional<u32> response_code, HTTP::HeaderList const& response_headers, ReadonlyBytes body, Function<void(ByteString)> const& on_success)
{
    if (m_request_timeout)
        m_request_timeout->stop();
    m_request_timeout = nullptr;

    if (had_network_error || !response_code.has_value()) {
        fail("Network error while contacting the report server."_string, ShouldRetry::Yes);
        return;
    }
    if (*response_code < 200 || *response_code >= 300) {
        auto retry_after = response_headers.get("Retry-After"sv).value_or({});
        struct Refusal {
            String message;
            ShouldRetry should_retry { ShouldRetry::No };
            u32 retry_after_ms { 0 };
        } refusal;
        FFI::webview_report_read_refusal(
            *response_code, ffi_bytes(activity), ffi_bytes(retry_after), ffi_bytes(StringView { body }), &refusal,
            [](void* context, FFI::FfiBytes message, bool is_transient, u32 retry_after_ms) {
                *static_cast<Refusal*>(context) = {
                    MUST(String::from_utf8(string_view(message))),
                    is_transient ? ShouldRetry::Yes : ShouldRetry::No,
                    retry_after_ms,
                };
            });
        fail(move(refusal.message), refusal.should_retry, refusal.retry_after_ms);
        return;
    }
    on_success(ByteString::copy(body));
}

void ReportSubmission::finish()
{
    // Reporting success can release the last reference to this submission.
    NonnullRefPtr protector = *this;

    if (m_request_timeout) {
        m_request_timeout->stop();
        m_request_timeout = nullptr;
    }
    did_send();
    m_self_while_in_flight = nullptr;
    if (on_sent)
        on_sent();
    did_finish();
}

void ReportSubmission::did_finish()
{
    auto finished = move(on_finished);
    on_finished = nullptr;
    if (finished)
        finished();
}

void ReportSubmission::fail(String reason, ShouldRetry should_retry, u32 retry_after_ms)
{
    // Reporting the final failure can release the last reference to this submission.
    NonnullRefPtr protector = *this;

    if (m_request_timeout) {
        m_request_timeout->stop();
        m_request_timeout = nullptr;
    }

    if (should_retry == ShouldRetry::No || m_attempt >= maximum_attempts) {
        m_self_while_in_flight = nullptr;
        if (on_failed)
            on_failed(Failure::Sending, move(reason));
        did_finish();
        return;
    }

    // A server that asks for more time gets it.
    auto delay_ms = max(retry_after_ms, retry_delay_ms);
    auto retry_number = m_attempt++;
    if (on_retry)
        on_retry(move(reason), retry_number, maximum_attempts - 1, delay_ms / 1000);

    m_retry_timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(delay_ms),
        [weak_this = make_weak_ptr<ReportSubmission>()] {
            if (auto self = weak_this.strong_ref())
                self->begin_attempt();
        });
    m_retry_timer->start();
}

}
