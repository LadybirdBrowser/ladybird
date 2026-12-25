/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <LibWebView/CrashReportStore.h>
#include <LibWebView/StringFFI.h>
#include <LibWebView/WebUI/CrashReportsUI.h>

namespace WebView {

CrashReportsUI::~CrashReportsUI()
{
    if (m_list)
        FFI::webview_crash_report_list_destroy(m_list);
}

void CrashReportsUI::register_interfaces()
{
    register_interface("loadReports"sv, [this](auto const&) {
        load_reports();
    });
    register_interface("sendReports"sv, [this](auto const& data) {
        send_reports(data);
    });
    register_interface("deleteReports"sv, [this](auto const& data) {
        delete_reports(data);
    });
    register_interface("showReport"sv, [this](auto const& data) {
        show_report(data);
    });
}

void CrashReportsUI::crash_reports_changed()
{
    if (has_client())
        load_reports();
}

void CrashReportsUI::load_reports()
{
    auto& store = CrashReportStore::the();
    auto& outbox = CrashReportOutbox::the();
    if (!m_list)
        m_list = FFI::webview_crash_report_list_create();

    Vector<ByteString> names;
    if (auto pending = store.pending_report_names(); pending.is_error())
        warnln("Could not list crash reports: {}", pending.error());
    else
        names = pending.release_value();

    // What the reports below point to.
    struct Choices {
        Optional<String> website;
        Optional<CrashReportReview::PreparedSubmission> attempt;
        FFI::FfiBytes ffi_website;
        FFI::FfiBytes ffi_attempt_url;
        FFI::FfiFailedAttempt ffi_attempt;
    };
    Vector<Choices> choices;
    choices.ensure_capacity(names.size());
    Vector<FFI::FfiPendingReport> reports;
    reports.ensure_capacity(names.size());

    for (auto const& name : names) {
        if (!FFI::webview_crash_report_list_has_read(m_list, ffi_bytes(name))) {
            auto report = store.saved_report(name);
            if (report.is_error()) {
                warnln("Could not read crash report {}: {}", name, report.error());
                FFI::webview_crash_report_list_did_read(m_list, ffi_bytes(name), nullptr);
            } else {
                auto text = ffi_bytes(report.value().text);
                FFI::webview_crash_report_list_did_read(m_list, ffi_bytes(name), &text);
            }
        }

        choices.unchecked_append({ .website = store.website(name), .attempt = outbox.failed_attempt(name), .ffi_website = {}, .ffi_attempt_url = {}, .ffi_attempt = {} });
        auto& [website, attempt, ffi_website, ffi_attempt_url, ffi_attempt] = choices.last();
        if (website.has_value())
            ffi_website = ffi_bytes(*website);
        if (attempt.has_value()) {
            if (attempt->url.has_value())
                ffi_attempt_url = ffi_bytes(*attempt->url);
            ffi_attempt = { ffi_bytes(attempt->description), attempt->url.has_value() ? &ffi_attempt_url : nullptr };
        }
        reports.unchecked_append({
            .name = ffi_bytes(name),
            .website = website.has_value() ? &ffi_website : nullptr,
            .is_sending = outbox.is_sending(name),
            .could_not_send = outbox.could_not_send(name),
            .failed_attempt = attempt.has_value() ? &ffi_attempt : nullptr,
        });
    }

    String rows;
    FFI::webview_crash_report_list_rows(m_list, reports.data(), reports.size(), &rows, set_string);
    async_send_message("loadReports"sv, MUST(JsonValue::from_string(rows)));
}

void CrashReportsUI::send_reports(JsonValue const& data)
{
    if (!data.is_array())
        return;

    Vector<CrashReportOutbox::Report> reports;
    data.as_array().for_each([&](JsonValue const& value) {
        if (!value.is_object())
            return;
        auto name = value.as_object().get_string("name"sv);
        auto description = value.as_object().get_string("description"sv);
        if (!name.has_value())
            return;

        // The website only ever leaves this computer because the user ticked its box for this report.
        auto report_name = name->to_byte_string();
        Optional<String> url;
        if (value.as_object().get_bool("includeWebsite"sv).value_or(false))
            url = CrashReportStore::the().website(report_name);
        reports.append({ move(report_name), description.has_value() ? *description : String {}, move(url) });
    });

    CrashReportOutbox::the().send(move(reports));
}

void CrashReportsUI::delete_reports(JsonValue const& data)
{
    if (!data.is_array())
        return;

    Vector<ByteString> names;
    data.as_array().for_each([&](JsonValue const& value) {
        if (value.is_string())
            names.append(value.as_string().to_byte_string());
    });

    CrashReportOutbox::the().remove(names);
}

void CrashReportsUI::show_report(JsonValue const& data)
{
    if (!data.is_string())
        return;

    auto name = data.as_string().to_byte_string();
    auto report = CrashReportStore::the().saved_report(name);
    if (report.is_error()) {
        warnln("Could not read crash report {}: {}", name, report.error());
        return;
    }

    JsonObject message;
    message.set("name"sv, String::from_utf8_with_replacement_character(name));
    message.set("text"sv, String::from_utf8_with_replacement_character(report.value().text));
    async_send_message("showReport"sv, move(message));
}

}
