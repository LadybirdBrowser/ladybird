/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "ReportServer.h"
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/LexicalPath.h>
#include <LibCore/Directory.h>
#include <LibCore/Environment.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibFileSystem/FileSystem.h>
#include <LibTest/TestCase.h>
#include <LibWebView/CrashReportOutbox.h>
#include <LibWebView/CrashReportReview.h>

using namespace ReportServerTest;

namespace {

constexpr auto report_text = "Ladybird crash report, format 1\n"
                             "Process: ladybird-render\n"
                             "Browser: Example Browser\n"
                             "Version: 1.0\n"
                             "Build configuration: Release\n"
                             "Kernel release: 6.17.0\n"
                             "OS version: 26.04\n"
                             "Distribution: ubuntu\n"
                             "Install method: flatpak\n"
                             "Flatpak runtime: org.kde.Platform 6.10\n"
                             "Virtual machine: no\n"
                             "Logical CPUs: 8\n"
                             "Memory: 16 GiB\n"
                             "Desktop: KDE\n"
                             "Session type: wayland\n"
                             "UI toolkit: Qt 6.10.1\n"
                             "UI platform: wayland\n"
                             "Platform features: [{\"id\":\"gpu_painting\",\"state\":\"Enabled\"}]\n"
                             "GPU device: NVIDIA GeForce RTX 3090 (10de:2204)\n"
                             "GPU driver: NVIDIA 615.78.08\n"
                             "Platform facts: {}\n"
                             "Termination signal: SIGSEGV\n"
                             "Termination signal number: 11\n"
                             "\n"
                             "Native stack (binary build ID, object address):\n"
                             "#0 abcdef 0x1234 Web::Page::crash()\n"sv;

constexpr auto windows_report_text = "Ladybird crash report, format 1\n"
                                     "Process: ladybird-render\n"
                                     "Version: 1.0\n"
                                     "Build configuration: Release\n"
                                     "Termination exception: EXCEPTION_ACCESS_VIOLATION\n"
                                     "Termination exception code: 0xc0000005\n"
                                     "\n"
                                     "Native stack (binary build ID, object address):\n"
                                     "#0 abcdef 0x1234\n"sv;

struct Outcome {
    bool sent { false };
    Optional<WebView::ReportSubmission::Failure> failure;
    String reason;
    Vector<u32> retry_delays;

    bool is_finished() const { return sent || failure.has_value(); }
};

void track(WebView::CrashReportReview& review, Outcome& outcome)
{
    outcome = {};
    review.on_retry = [&outcome](String const&, u32 retry_number, u32 maximum_retries, u32 delay_seconds) {
        VERIFY(retry_number == outcome.retry_delays.size() + 1);
        VERIFY(maximum_retries == WebView::ReportSubmission::maximum_attempts - 1);
        outcome.retry_delays.append(delay_seconds);
    };
    review.on_sent = [&outcome] { outcome.sent = true; };
    review.on_failed = [&outcome](auto failure, String const& reason) {
        outcome.failure = failure;
        outcome.reason = reason;
    };
}

ByteString write_report(ByteString const& directory, StringView name, StringView text = report_text)
{
    auto reports = MUST(Core::Directory::create(directory, Core::Directory::CreateDirectories::Yes));
    auto file = MUST(reports.open(name, Core::File::OpenMode::Write));
    MUST(file->write_until_depleted(text.bytes()));
    return name;
}

}

TEST_CASE(crash_report_submission)
{
    Test::HeadlessTestEnvironment environment { "TestCrashReportSubmission"sv };
    auto const& test_directory = environment.directory();

    MUST(Core::Environment::set("XDG_CONFIG_HOME"sv, LexicalPath::join(test_directory, "config"sv).string(), Core::Environment::Overwrite::Yes));

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    ReportServer server;
    MUST(Core::Environment::set("LADYBIRD_REPORTS_ENDPOINT"sv, server.endpoint(), Core::Environment::Overwrite::Yes));

    auto reports_directory = LexicalPath::join(test_directory, "CrashReports"sv).string();
    WebView::CrashReportStore store { reports_directory };
    WebView::CrashReportReview review { store };
    Outcome outcome;
    track(review, outcome);

    // A server that is briefly unavailable, or asks for time, gets another attempt after the delay it asks for.
    auto name = write_report(reports_directory, "2026-10-01T12-00-00Z-ladybird-render-abc123.txt"sv);
    MUST(review.open(name));
    server.respond_with({ 503, "{}", {} });
    server.respond_with(challenge("first"sv));
    server.respond_with({ 429, "{}", "Retry-After: 4\r\n" });
    server.respond_with(challenge("second"sv));
    server.respond_with({ 200, R"({"receipt":"receipt-1"})", {} });

    VERIFY(!review.send("I clicked a link"_string, "https://example.com/"_string).has_value());
    Core::EventLoop::current().spin_until([&] { return outcome.is_finished(); });
    VERIFY(outcome.sent);
    VERIFY(server.has_answered_everything());
    VERIFY((outcome.retry_delays == Vector<u32> { 3, 4 }));

    VERIFY(server.requests.size() == 5);
    VERIFY(server.requests[0].path == "/api/v1/challenges"sv);
    VERIFY(server.requests[2].path == "/api/v1/reports"sv);
    VERIFY(server.requests[4].path == "/api/v1/reports"sv);

    auto const& upload = server.requests[4];
    VERIFY(upload.headers.get("x-ladybird-challenge"sv) == "second"sv);
    VERIFY(upload.headers.get("x-ladybird-nonce"sv) == "0"sv);

    auto content_type = upload.headers.get("content-type"sv).value();
    VERIFY(content_type.starts_with("multipart/form-data; boundary="sv));
    auto manifest_text = multipart_part(upload.body, "manifest"sv);
    VERIFY(multipart_part(upload.body, "diagnostics"sv) == report_text);

    // Each attempt sends the same manifest, so the server can tell a repeated submission from a new one.
    auto challenge_body = JsonValue::from_string(server.requests[3].body).release_value();
    VERIFY(challenge_body.as_object().get_string("manifest_digest"sv)->bytes_as_string_view() == sha256_hex(manifest_text));
    VERIFY(server.requests[0].body == server.requests[3].body);

    auto manifest = JsonValue::from_string(manifest_text).release_value().as_object();
    VERIFY(manifest.get_integer<u32>("protocol"sv) == 1u);
    VERIFY(manifest.get_string("kind"sv) == "crash"sv);
    VERIFY(manifest.get_string("client_version"sv) == "1.0"sv);
    VERIFY(manifest.get_string("build"sv) == "Release"sv);
    auto submission_id = manifest.get_string("submission_id"sv).value();
    VERIFY(submission_id.bytes().size() == 36);
    VERIFY(submission_id.bytes_as_string_view()[14] == '4');

    VERIFY(manifest_field(manifest, "description"sv)->as_string() == "I clicked a link"sv);
    VERIFY(manifest_field(manifest, "url"sv)->as_string() == "https://example.com/"sv);
    VERIFY(manifest_field(manifest, "signal"sv)->as_string() == "SIGSEGV"sv);
    VERIFY(!manifest_field(manifest, "exception"sv).has_value());
    VERIFY(manifest_field(manifest, "process"sv)->as_string() == "ladybird-render"sv);
    VERIFY(manifest_field(manifest, "browser_name"sv)->as_string() == "Example Browser"sv);
    VERIFY(manifest_field(manifest, "kernel_release"sv)->as_string() == "6.17.0"sv);
    VERIFY(manifest_field(manifest, "os_version"sv)->as_string() == "26.04"sv);
    VERIFY(manifest_field(manifest, "distribution"sv)->as_string() == "ubuntu"sv);
    VERIFY(manifest_field(manifest, "install_method"sv)->as_string() == "flatpak"sv);
    VERIFY(manifest_field(manifest, "flatpak_runtime"sv)->as_string() == "org.kde.Platform 6.10"sv);
    VERIFY(manifest_field(manifest, "virtual_machine"sv)->as_string() == "no"sv);
    VERIFY(manifest_field(manifest, "logical_cpus"sv)->as_string() == "8"sv);
    VERIFY(manifest_field(manifest, "memory"sv)->as_string() == "16 GiB"sv);
    VERIFY(manifest_field(manifest, "desktop"sv)->as_string() == "KDE"sv);
    VERIFY(manifest_field(manifest, "session_type"sv)->as_string() == "wayland"sv);
    VERIFY(manifest_field(manifest, "ui_toolkit"sv)->as_string() == "Qt 6.10.1"sv);
    VERIFY(manifest_field(manifest, "ui_platform"sv)->as_string() == "wayland"sv);
    auto features = manifest_field(manifest, "platform_features"sv)->as_array();
    VERIFY(features.size() == 1);
    VERIFY(features.at(0).as_object().get_string("id"sv) == "gpu_painting"sv);
    VERIFY(manifest_field(manifest, "gpu_device"sv)->as_string() == "NVIDIA GeForce RTX 3090 (10de:2204)"sv);
    VERIFY(manifest_field(manifest, "gpu_driver"sv)->as_string() == "NVIDIA 615.78.08"sv);
    // The full facts stay in the attached text.
    VERIFY(!manifest_field(manifest, "platform_facts"sv).has_value());

    auto attachments = manifest.get_array("attachments"sv).value();
    VERIFY(attachments.size() == 1);
    auto const& attachment = attachments.at(0).as_object();
    VERIFY(attachment.get_string("id"sv) == "diagnostics"sv);
    VERIFY(attachment.get_string("name"sv) == "crash-diagnostics.txt"sv);
    VERIFY(attachment.get_integer<size_t>("size"sv) == report_text.length());
    VERIFY(attachment.get_string("sha256"sv)->bytes_as_string_view() == sha256_hex(report_text));

    // Once the server has a report, the local copy has done its job.
    VERIFY(!FileSystem::exists(LexicalPath::join(reports_directory, "Seen"sv, name).string()));
    VERIFY(MUST(store.pending_report_names()).is_empty());

    // A report from Windows names the exception that ended its process.
    server.requests.clear();
    track(review, outcome);
    name = write_report(reports_directory, "2026-10-01T12-30-00Z-ladybird-render-abc123.txt"sv, windows_report_text);
    MUST(review.open(name));
    server.respond_with(challenge("windows"sv));
    server.respond_with({ 200, R"({"receipt":"receipt-windows"})", {} });
    VERIFY(!review.send(""_string, {}).has_value());
    Core::EventLoop::current().spin_until([&] { return outcome.is_finished(); });
    VERIFY(outcome.sent);
    VERIFY(server.requests.size() == 2);
    manifest = JsonValue::from_string(multipart_part(server.requests[1].body, "manifest"sv)).release_value().as_object();
    VERIFY(manifest_field(manifest, "exception"sv)->as_string() == "EXCEPTION_ACCESS_VIOLATION"sv);
    VERIFY(manifest_field(manifest, "exception_code"sv)->get_u64() == 0xc0000005u);
    VERIFY(!manifest_field(manifest, "signal"sv).has_value());

    // A request the server rejects would be rejected again, so it ends the submission until the user tries again.
    server.requests.clear();
    track(review, outcome);
    name = write_report(reports_directory, "2026-10-01T13-00-00Z-ladybird-render-abc123.txt"sv);
    MUST(review.open(name));
    server.respond_with({ 400, R"({"error":"Line one\nLine two"})", {} });

    VERIFY(!review.send(""_string, {}).has_value());
    Core::EventLoop::current().spin_until([&] { return outcome.is_finished(); });
    VERIFY(outcome.failure == WebView::ReportSubmission::Failure::Sending);
    VERIFY(outcome.reason == "Report server returned 400 while requesting a challenge."sv);
    VERIFY(outcome.retry_delays.is_empty());
    VERIFY(server.requests.size() == 1);

    // Trying again sends the manifest that was prepared the first time, submission ID included.
    track(review, outcome);
    server.respond_with(challenge("third"sv));
    server.respond_with({ 200, R"({"receipt":"receipt-2"})", {} });
    VERIFY(!review.send(""_string, {}).has_value());
    Core::EventLoop::current().spin_until([&] { return outcome.is_finished(); });
    VERIFY(outcome.sent);
    VERIFY(server.requests.size() == 3);
    VERIFY(server.requests[0].body == server.requests[1].body);
    manifest = JsonValue::from_string(multipart_part(server.requests[2].body, "manifest"sv)).release_value().as_object();
    VERIFY(!manifest_field(manifest, "description"sv).has_value());
    VERIFY(!manifest_field(manifest, "url"sv).has_value());

    // Other choices than those of a failed or canceled attempt make a new submission, which carries only those.
    server.requests.clear();
    track(review, outcome);
    name = write_report(reports_directory, "2026-10-01T13-30-00Z-ladybird-render-abc123.txt"sv);
    MUST(review.open(name));
    server.respond_with({ 400, R"({"error":"Text field is too large"})", {} });
    VERIFY(!review.send("I clicked a link"_string, "https://example.com/"_string).has_value());
    Core::EventLoop::current().spin_until([&] { return outcome.is_finished(); });
    VERIFY(outcome.failure == WebView::ReportSubmission::Failure::Sending);
    VERIFY(outcome.reason == "Report server returned 400 while requesting a challenge: Text field is too large."sv);

    track(review, outcome);
    server.respond_with(challenge("changed"sv));
    server.respond_with({ 200, R"({"receipt":"receipt-changed"})", {} });
    VERIFY(!review.send("I opened a menu"_string, {}).has_value());
    Core::EventLoop::current().spin_until([&] { return outcome.is_finished(); });
    VERIFY(outcome.sent);
    VERIFY(server.requests.size() == 3);
    VERIFY(server.requests[0].body != server.requests[1].body);
    manifest = JsonValue::from_string(multipart_part(server.requests[2].body, "manifest"sv)).release_value().as_object();
    VERIFY(manifest_field(manifest, "description"sv)->as_string() == "I opened a menu"sv);
    VERIFY(!manifest_field(manifest, "url"sv).has_value());
    VERIFY(manifest.get_string("submission_id"sv).value() != submission_id);

    // A report on its way keeps going when the screen that showed its review goes away, along with the store it was
    // given.
    server.requests.clear();
    name = write_report(reports_directory, "2026-10-01T14-00-00Z-ladybird-gpu-abc123.txt"sv);
    {
        WebView::CrashReportStore departing_store { reports_directory };
        WebView::CrashReportReview departing_review { departing_store };
        MUST(departing_review.open(name));
        server.respond_with(challenge("fourth"sv));
        server.respond_with({ 200, R"({"receipt":"receipt-3"})", {} });
        VERIFY(!departing_review.send(""_string, {}).has_value());
    }
    Core::EventLoop::current().spin_until([&] { return server.has_answered_everything() && !FileSystem::exists(LexicalPath::join(reports_directory, "Seen"sv, name).string()); });
    VERIFY(server.requests.size() == 2);
    VERIFY(server.requests[1].path == "/api/v1/reports"sv);

    // Only one place sends a report at a time, and a report sent from a review counts as on its way until it has gone,
    // even when the review goes first.
    WebView::CrashReportOutbox outbox { store };
    name = write_report(reports_directory, "2026-10-01T15-00-00Z-ladybird-render-abc123.txt"sv);
    {
        WebView::CrashReportReview first_review { store };
        WebView::CrashReportReview second_review { store };
        MUST(first_review.open(name));
        MUST(second_review.open(name));
        server.respond_with(challenge("fifth"sv));
        server.respond_with({ 200, R"({"receipt":"receipt-4"})", {} });
        VERIFY(!outbox.send_from_review(first_review, ""_string, {}).has_value());
        VERIFY(outbox.is_sending(name));
        VERIFY(outbox.send_from_review(second_review, ""_string, {}).has_value());
    }
    Core::EventLoop::current().spin_until([&] { return !outbox.is_sending(name); });
    VERIFY(MUST(store.pending_report_names()).is_empty());

    // Choosing to keep nothing stops what a review has started.
    name = write_report(reports_directory, "2026-10-01T16-00-00Z-ladybird-render-abc123.txt"sv);
    {
        WebView::CrashReportReview review_to_stop { store };
        MUST(review_to_stop.open(name));
        auto requests_before = server.requests.size();
        VERIFY(!outbox.send_from_review(review_to_stop, ""_string, {}).has_value());
        VERIFY(outbox.is_sending(name));
        // Stopping a request doesn't recall one already on its way, which could then reach the server later and take
        // the response queued for the next report. So stop it once the server has it, unanswered.
        Core::EventLoop::current().spin_until([&] { return server.requests.size() > requests_before; });
        outbox.discard_all();
        VERIFY(!outbox.is_sending(name));
    }
    VERIFY(MUST(store.pending_report_names()).is_empty());

    // Reports still waiting behind one that failed after retries keep what the user chose for them.
    auto first_name = write_report(reports_directory, "2026-10-01T17-00-00Z-ladybird-render-abc123.txt"sv);
    auto second_name = write_report(reports_directory, "2026-10-01T18-00-00Z-ladybird-render-abc123.txt"sv);
    server.respond_with({ 503, "{}", {} });
    server.respond_with({ 400, "{}", {} });
    Vector<WebView::CrashReportOutbox::Report> reports;
    reports.append({ first_name, "I clicked a link"_string, "https://example.com/"_string });
    reports.append({ second_name, "I clicked a link"_string, "https://example.com/other"_string });
    outbox.send(move(reports));
    Core::EventLoop::current().spin_until([&] { return !outbox.is_sending(first_name) && !outbox.is_sending(second_name); });
    VERIFY(outbox.could_not_send(second_name));
    VERIFY(outbox.failed_attempt(second_name)->description == "I clicked a link"sv);
    VERIFY(outbox.failed_attempt(second_name)->url == "https://example.com/other"sv);

    // A report that fails after its review went away keeps what the user chose, and its submission ID.
    name = write_report(reports_directory, "2026-10-01T19-00-00Z-ladybird-render-abc123.txt"sv);
    {
        WebView::CrashReportReview departing_review { store };
        MUST(departing_review.open(name));
        server.respond_with({ 400, "{}", {} });
        VERIFY(!outbox.send_from_review(departing_review, "I closed the tab"_string, {}).has_value());
    }
    Core::EventLoop::current().spin_until([&] { return !outbox.is_sending(name); });
    VERIFY(outbox.could_not_send(name));
    VERIFY(outbox.failed_attempt(name)->description == "I closed the tab"sv);
    VERIFY(!outbox.failed_attempt(name)->manifest.is_empty());

    outln("PASS: Crash reports reach the report server in the format it expects");
}
