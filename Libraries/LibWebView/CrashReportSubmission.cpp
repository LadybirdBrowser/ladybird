/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Hex.h>
#include <LibCore/ImmutableBytes.h>
#include <LibCrypto/Hash/Hash.h>
#include <LibWebView/CrashReportStore.h>
#include <LibWebView/CrashReportSubmission.h>
#include <LibWebView/StringFFI.h>

namespace WebView {

static ByteString sha256_hex(ReadonlyBytes bytes)
{
    return encode_hex(Crypto::Hash::digest(Crypto::Hash::HashKind::SHA256, bytes).bytes());
}

NonnullRefPtr<CrashReportSubmission> CrashReportSubmission::create(CrashReportStore const& store, Options options)
{
    return adopt_ref(*new CrashReportSubmission(store, move(options)));
}

// A crash report submission removes the local copy after the server acknowledges it. It can outlive the review that
// started it, and so the store that review was given, which is why it keeps a store of its own.
CrashReportSubmission::CrashReportSubmission(CrashReportStore const& store, Options options)
    : m_store(store)
    , m_options(move(options))
{
}

CrashReportSubmission::~CrashReportSubmission() = default;

ErrorOr<ReportSubmission::Payload, String> CrashReportSubmission::prepare()
{
    auto report = m_store.saved_report(m_options.report_name);
    if (report.is_error()) {
        warnln("Could not read the crash report for sending: {}", report.error());
        return "Could not prepare this report."_string;
    }
    if (sha256_hex(report.value().text.bytes()) != m_options.reviewed_text_digest) {
        warnln("Crash report {} changed after it was reviewed", m_options.report_name);
        return "This report changed after it was reviewed, so it was not sent."_string;
    }

    auto const& text = report.value().text;
    Vector<Attachment> attachments;
    attachments.append({
        .kind = AttachmentKind::CrashDiagnostics,
        .content = MUST(Core::ImmutableBytes::copy(text.bytes())),
    });

    auto manifest = move(m_options.manifest);
    if (manifest.is_empty())
        FFI::webview_crash_report_manifest(ffi_bytes(text), ffi_bytes(m_options.description), ffi_bytes(m_options.url), &manifest, set_byte_string);
    return Payload { move(manifest), move(attachments) };
}

void CrashReportSubmission::did_send()
{
    if (auto result = m_store.remove_report(m_options.report_name); result.is_error())
        warnln("Could not remove the sent crash report: {}", result.error());
}

}
