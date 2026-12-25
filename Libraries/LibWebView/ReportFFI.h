/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Vector.h>
#include <LibWebView/ReportDetail.h>
#include <LibWebView/ReportSubmission.h>
#include <LibWebView/StringFFI.h>

namespace WebView {

inline Vector<FFI::FfiReportAttachment> ffi_attachments(ReadonlySpan<ReportSubmission::Attachment> attachments)
{
    static_assert(to_underlying(ReportSubmission::AttachmentKind::WebCompatDiagnostics) == to_underlying(FFI::ReportAttachmentKind::WebCompatDiagnostics));
    static_assert(to_underlying(ReportSubmission::AttachmentKind::Screenshot) == to_underlying(FFI::ReportAttachmentKind::Screenshot));

    Vector<FFI::FfiReportAttachment> result;
    result.ensure_capacity(attachments.size());
    for (auto const& attachment : attachments)
        result.unchecked_append({ static_cast<FFI::ReportAttachmentKind>(attachment.kind), ffi_bytes(StringView { attachment.content.bytes() }) });
    return result;
}

// A callback whose context is the Vector<ReportDetail> to add to.
inline void append_report_detail(void* context, FFI::FfiBytes label, FFI::FfiBytes value, bool is_code)
{
    static_cast<Vector<ReportDetail>*>(context)->append({
        MUST(String::from_utf8(string_view(label))),
        MUST(String::from_utf8(string_view(value))),
        is_code,
    });
}

}
