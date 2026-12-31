/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI through which LibWebView builds, shows and sends reports.

use std::ffi::c_void;

use crate::ffi_bytes::{FfiBytes, OnBytes};
use crate::rust_panic::abort_on_panic;

use super::ReportDetail;
use super::crash_report::{CapturedCrash, Crash, Frame, ModuleFile, SignalContext, SymbolServerKeys, TerminationKind};
use super::crash_report_list::{CrashReportList, FailedAttempt, PendingReport};
use super::diagnostics::CrashReportDiagnostics;
use super::submission::{
    Attachment, BuildInformation, Challenge, Refusal, ReportAttachmentKind, challenge_request, crash_report_manifest,
    has_receipt, multipart_body, solve_challenge,
};
use super::web_compat::WebCompatReport;

type OnReportDetail = unsafe extern "C" fn(context: *mut c_void, label: FfiBytes, value: FfiBytes, is_code: bool);

/// # Safety
/// `on_detail` must accept `context`.
unsafe fn hand_over_details(details: &[ReportDetail], context: *mut c_void, on_detail: OnReportDetail) {
    for detail in details {
        let label = FfiBytes::from_slice(detail.label.as_bytes());
        let value = FfiBytes::from_slice(detail.value.as_bytes());
        // SAFETY: The caller gives a callback that takes the context.
        unsafe { on_detail(context, label, value, detail.is_code) };
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiCrashFrame {
    pub is_valid: bool,
    pub binary: FfiBytes,
    pub address: u64,
    pub description: FfiBytes,
}

impl FfiCrashFrame {
    /// # Safety
    /// The fields lend their bytes for `'a`.
    unsafe fn to_frame<'a>(self) -> Frame<'a> {
        // SAFETY: The caller lends the bytes.
        let (binary, description) = unsafe { (self.binary.as_slice(), self.description.as_slice()) };
        Frame {
            is_valid: self.is_valid,
            binary,
            address: self.address,
            description,
        }
    }
}

#[repr(C)]
pub struct FfiCrashModuleFile {
    pub binary: FfiBytes,
    pub path: FfiBytes,
    /// These three are empty and zero except on Windows.
    pub pdb_name: FfiBytes,
    pub timestamp: u32,
    pub image_size: u32,
}

#[repr(C)]
pub struct FfiCrashSignalContext {
    pub program_counter: FfiCrashFrame,
    pub return_address: FfiCrashFrame,
    pub return_address_is_candidate: bool,
    pub has_fault_address: bool,
    pub fault_address: u64,
}

/// What a crash handler recorded. The pointers are null for what it did not.
#[repr(C)]
pub struct FfiCapturedCrash {
    pub signal: i32,
    pub code: i32,
    pub context: *const FfiCrashSignalContext,
    pub failure_kind: u32,
    pub failure_message: FfiBytes,
    pub failure_message_is_truncated: bool,
    pub executable: *const FfiBytes,
}

#[repr(C)]
pub struct FfiCrash {
    pub browser_name: FfiBytes,
    pub process: FfiBytes,
    pub crashed_at: i64,
    pub description: FfiBytes,
    pub platform_features: FfiBytes,
    pub vulkan_device: FfiBytes,
    pub webgl_render_node: FfiBytes,
    pub webgl_renderer: FfiBytes,
    pub termination_kind: TerminationKind,
    pub termination_value: i32,
    /// Null if the process left no record.
    pub captured: *const FfiCapturedCrash,
    pub stack: *const FfiCrashFrame,
    pub stack_size: usize,
    pub module_files: *const FfiCrashModuleFile,
    pub module_file_count: usize,
}

/// Hands `on_text` the text of the report of a crash.
///
/// # Safety
/// `crash` must lend what it points to for the call, and `on_text` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_write_crash_report(crash: &FfiCrash, context: *mut c_void, on_text: OnBytes) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the crash, and gives a callback that takes the context.
        unsafe {
            let [browser_name, process, description, platform_features] = [
                crash.browser_name,
                crash.process,
                crash.description,
                crash.platform_features,
            ]
            .map(|bytes| bytes.to_string_lossy());
            let captured = crash.captured.as_ref().map(|captured| CapturedCrash {
                signal: captured.signal,
                code: captured.code,
                context: captured.context.as_ref().map(|context| SignalContext {
                    program_counter: context.program_counter.to_frame(),
                    return_address: context.return_address.to_frame(),
                    return_address_is_candidate: context.return_address_is_candidate,
                    fault_address: context.has_fault_address.then_some(context.fault_address),
                }),
                failure_kind: captured.failure_kind,
                failure_message: captured.failure_message.as_slice(),
                failure_message_is_truncated: captured.failure_message_is_truncated,
                executable: captured.executable.as_ref().map(|executable| executable.as_slice()),
            });
            let text = Crash {
                browser_name: &browser_name,
                process: &process,
                crashed_at: crash.crashed_at,
                description: &description,
                platform_features: &platform_features,
                devices: [
                    ("Compositor Vulkan device", crash.vulkan_device.as_slice()),
                    ("WebGL EGL render node", crash.webgl_render_node.as_slice()),
                    ("WebGL GL_RENDERER", crash.webgl_renderer.as_slice()),
                ],
                termination_kind: crash.termination_kind,
                termination_value: crash.termination_value,
                captured,
                stack: ak::slice_from_raw_parts(crash.stack, crash.stack_size)
                    .iter()
                    .map(|frame| frame.to_frame())
                    .collect(),
                module_files: ak::slice_from_raw_parts(crash.module_files, crash.module_file_count)
                    .iter()
                    .map(|file| ModuleFile {
                        binary: file.binary.as_slice(),
                        path: file.path.as_slice(),
                        symbol_server_keys: (file.image_size != 0).then(|| SymbolServerKeys {
                            timestamp: file.timestamp,
                            image_size: file.image_size,
                            pdb_name: file.pdb_name.as_slice(),
                        }),
                    })
                    .collect(),
            }
            .write_report();
            on_text(context, FfiBytes::from_slice(text.as_bytes()));
        }
    });
}

/// Hands over the time of the crash, in seconds since the Unix epoch, if the report says when that was, and then what
/// else the review shows of it.
///
/// # Safety
/// `text` must lend its bytes for the call, and the callbacks must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_crash_report_details(
    text: FfiBytes,
    context: *mut c_void,
    on_crash_time: unsafe extern "C" fn(context: *mut c_void, seconds: i64),
    on_detail: OnReportDetail,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the text, and gives callbacks that take the context.
        unsafe {
            let text = text.to_string_lossy();
            let diagnostics = CrashReportDiagnostics::parse(&text);
            if let Some(crashed_at) = diagnostics.crashed_at() {
                on_crash_time(context, crashed_at);
            }
            hand_over_details(&diagnostics.details(), context, on_detail);
        }
    });
}

/// # Safety
/// The arguments must lend their bytes for the call, and `on_manifest` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_crash_report_manifest(
    text: FfiBytes,
    description: FfiBytes,
    url: FfiBytes,
    context: *mut c_void,
    on_manifest: OnBytes,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes, and gives a callback that takes the context.
        unsafe {
            let manifest = crash_report_manifest(
                &text.to_string_lossy(),
                text.as_slice(),
                &description.to_string_lossy(),
                &url.to_string_lossy(),
            );
            on_manifest(context, FfiBytes::from_slice(manifest.as_bytes()));
        }
    });
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiReportAttachment {
    pub kind: ReportAttachmentKind,
    pub content: FfiBytes,
}

/// # Safety
/// `attachments` must point to `count` attachments that lend their bytes for `'a`.
unsafe fn attachments_from<'a>(attachments: *const FfiReportAttachment, count: usize) -> Vec<Attachment<'a>> {
    // SAFETY: The caller lends the attachments.
    unsafe { ak::slice_from_raw_parts(attachments, count) }
        .iter()
        .map(|attachment| Attachment {
            kind: attachment.kind,
            // SAFETY: The caller lends the bytes.
            content: unsafe { attachment.content.as_slice() },
        })
        .collect()
}

#[repr(C)]
pub struct FfiWebCompatReport {
    pub url: FfiBytes,
    pub user_agent: FfiBytes,
    pub viewport_width: i32,
    pub viewport_height: i32,
    pub device_pixel_ratio: f64,
    pub zoom_level: f64,
    pub browser_name: FfiBytes,
    pub browser_version: FfiBytes,
    pub platform: FfiBytes,
    pub architecture: FfiBytes,
    pub git_commit: FfiBytes,
    pub build_configuration: FfiBytes,
    pub system: FfiBytes,
}

impl FfiWebCompatReport {
    /// # Safety
    /// The fields lend their bytes for the call.
    unsafe fn with<R>(&self, callback: impl FnOnce(&WebCompatReport<'_>) -> R) -> R {
        // SAFETY: The caller lends the bytes.
        let text = [
            self.url,
            self.user_agent,
            self.browser_name,
            self.browser_version,
            self.platform,
            self.architecture,
            self.git_commit,
            self.build_configuration,
            self.system,
        ]
        .map(|bytes| unsafe { bytes.to_string_lossy() });
        let [
            url,
            user_agent,
            browser_name,
            browser_version,
            platform,
            architecture,
            git_commit,
            build_configuration,
            system,
        ] = &text;
        callback(&WebCompatReport {
            url,
            user_agent,
            viewport_width: self.viewport_width,
            viewport_height: self.viewport_height,
            device_pixel_ratio: self.device_pixel_ratio,
            zoom_level: self.zoom_level,
            browser_version,
            build: BuildInformation {
                browser_name,
                platform,
                architecture,
                git_commit,
                build_configuration,
            },
            system,
        })
    }
}

/// # Safety
/// `report` must lend its bytes for the call, and `on_detail` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_web_compat_report_details(
    report: &FfiWebCompatReport,
    context: *mut c_void,
    on_detail: OnReportDetail,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the report, and gives a callback that takes the context.
        unsafe { hand_over_details(&report.with(|report| report.details()), context, on_detail) };
    });
}

/// `page_dumps` is null, and `platform_features` empty, unless the user includes them.
///
/// # Safety
/// The arguments must lend their bytes for the call, and `on_text` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_web_compat_report_diagnostics(
    report: &FfiWebCompatReport,
    build_information: FfiBytes,
    platform_features: FfiBytes,
    page_dumps: *const FfiBytes,
    context: *mut c_void,
    on_text: OnBytes,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes, and gives a callback that takes the context.
        unsafe {
            let build_information = build_information.to_string_lossy();
            let platform_features = platform_features.to_string_lossy();
            let page_dumps = page_dumps
                .as_ref()
                .map(|page_dumps| String::from_utf8_lossy(page_dumps.as_slice()));
            let text =
                report.with(|report| report.diagnostics(&build_information, &platform_features, page_dumps.as_deref()));
            on_text(context, FfiBytes::from_slice(text.as_bytes()));
        }
    });
}

/// # Safety
/// The arguments must lend their bytes for the call, `attachments` must point to `attachment_count` attachments, and
/// `on_manifest` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_web_compat_report_manifest(
    report: &FfiWebCompatReport,
    description: FfiBytes,
    platform_features: FfiBytes,
    attachments: *const FfiReportAttachment,
    attachment_count: usize,
    context: *mut c_void,
    on_manifest: OnBytes,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes and the attachments, and gives a callback that takes the context.
        unsafe {
            let description = description.to_string_lossy();
            let platform_features = platform_features.to_string_lossy();
            let attachments = attachments_from(attachments, attachment_count);
            let manifest = report.with(|report| report.manifest(&description, &platform_features, &attachments));
            on_manifest(context, FfiBytes::from_slice(manifest.as_bytes()));
        }
    });
}

/// Hands `on_body` the form that carries the report, and its content type.
///
/// # Safety
/// The arguments must lend their bytes for the call, `attachments` must point to `attachment_count` attachments, and
/// `on_body` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_report_multipart_body(
    manifest: FfiBytes,
    attachments: *const FfiReportAttachment,
    attachment_count: usize,
    context: *mut c_void,
    on_body: unsafe extern "C" fn(context: *mut c_void, content_type: FfiBytes, body: FfiBytes),
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes and the attachments, and gives a callback that takes the context.
        unsafe {
            let form = multipart_body(manifest.as_slice(), &attachments_from(attachments, attachment_count));
            on_body(
                context,
                FfiBytes::from_slice(form.content_type.as_bytes()),
                FfiBytes::from_slice(&form.body),
            );
        }
    });
}

/// # Safety
/// `manifest` must lend its bytes for the call, and `on_body` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_report_challenge_request(manifest: FfiBytes, context: *mut c_void, on_body: OnBytes) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes, and gives a callback that takes the context.
        unsafe {
            let request = challenge_request(manifest.as_slice());
            on_body(context, FfiBytes::from_slice(request.as_bytes()));
        }
    });
}

/// Hands over the challenge that the server sent, or why it cannot be taken up.
///
/// # Safety
/// `response` must lend its bytes for the call, and the callbacks must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_report_read_challenge(
    response: FfiBytes,
    context: *mut c_void,
    on_challenge: unsafe extern "C" fn(context: *mut c_void, token: FfiBytes, expected_work: u64),
    on_error: OnBytes,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes, and gives callbacks that take the context.
        unsafe {
            match Challenge::parse(response.as_slice()) {
                Ok(challenge) => on_challenge(
                    context,
                    FfiBytes::from_slice(challenge.token.as_bytes()),
                    challenge.expected_work,
                ),
                Err(error) => on_error(context, FfiBytes::from_slice(error.as_bytes())),
            }
        }
    });
}

/// Searches on the calling thread until it finds the nonce, or `is_cancelled` says that nobody waits for it. Returns
/// whether it wrote `nonce`.
///
/// # Safety
/// `token` must lend its bytes for the call, `expected_work` must be what `webview_report_read_challenge()` gave with it,
/// `is_cancelled` must accept `context` on the calling thread, and `nonce` must point to a number to write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_report_solve_challenge(
    token: FfiBytes,
    expected_work: u64,
    context: *mut c_void,
    is_cancelled: unsafe extern "C" fn(context: *mut c_void) -> bool,
    nonce: *mut u64,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the token, gives a callback that takes the context, and a number to write.
        unsafe {
            let solution = solve_challenge(token.as_slice(), expected_work, || is_cancelled(context));
            if let Some(solution) = solution {
                nonce.write(solution);
            }
            solution.is_some()
        }
    })
}

/// # Safety
/// `response` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_report_has_receipt(response: FfiBytes) -> bool {
    // SAFETY: The caller lends the bytes.
    abort_on_panic(|| has_receipt(unsafe { response.as_slice() }))
}

/// Hands over what to tell the user of a response that refuses a request, whether another attempt may go better, and how
/// long the server wants it to wait, or zero if it does not say.
///
/// # Safety
/// The arguments must lend their bytes for the call, and `on_refusal` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_report_read_refusal(
    status: u32,
    activity: FfiBytes,
    retry_after: FfiBytes,
    body: FfiBytes,
    context: *mut c_void,
    on_refusal: unsafe extern "C" fn(context: *mut c_void, message: FfiBytes, is_transient: bool, retry_after_ms: u32),
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes, and gives a callback that takes the context.
        unsafe {
            let refusal = Refusal::from_response(
                status,
                &activity.to_string_lossy(),
                &retry_after.to_string_lossy(),
                body.as_slice(),
            );
            on_refusal(
                context,
                FfiBytes::from_slice(refusal.message.as_bytes()),
                refusal.is_transient,
                refusal.retry_after_ms.unwrap_or(0),
            );
        }
    });
}

/// The caller owns the list.
#[unsafe(no_mangle)]
pub extern "C" fn webview_crash_report_list_create() -> *mut CrashReportList {
    Box::into_raw(Box::default())
}

/// # Safety
/// `list` must come from `webview_crash_report_list_create()`, and not have been destroyed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_crash_report_list_destroy(list: *mut CrashReportList) {
    // SAFETY: The caller passes a list it owns.
    abort_on_panic(|| drop(unsafe { Box::from_raw(list) }));
}

/// # Safety
/// `name` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_crash_report_list_has_read(list: &CrashReportList, name: FfiBytes) -> bool {
    // SAFETY: The caller lends the bytes.
    abort_on_panic(|| list.has_read(&unsafe { name.to_string_lossy() }))
}

/// `text` is null if the report cannot be read.
///
/// # Safety
/// The arguments must lend their bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_crash_report_list_did_read(
    list: &mut CrashReportList,
    name: FfiBytes,
    text: *const FfiBytes,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let (name, text) = unsafe { (name.to_string_lossy(), text.as_ref().map(|text| text.to_string_lossy())) };
        list.did_read(&name, text.as_deref());
    });
}

/// A report that waits. The pointers are null for what it does not have.
#[repr(C)]
pub struct FfiPendingReport {
    pub name: FfiBytes,
    pub website: *const FfiBytes,
    pub is_sending: bool,
    pub could_not_send: bool,
    pub failed_attempt: *const FfiFailedAttempt,
}

#[repr(C)]
pub struct FfiFailedAttempt {
    pub description: FfiBytes,
    pub url: *const FfiBytes,
}

/// Hands `on_json` the rows of the crash reports page, for reports that the list has read.
///
/// # Safety
/// `reports` must point to `report_count` reports that lend their bytes for the call, and `on_json` must accept
/// `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_crash_report_list_rows(
    list: &mut CrashReportList,
    reports: *const FfiPendingReport,
    report_count: usize,
    context: *mut c_void,
    on_json: OnBytes,
) {
    // SAFETY: The caller lends UTF-8 text, which other bytes are not taken for.
    let text = |bytes: &FfiBytes| std::str::from_utf8(unsafe { bytes.as_slice() }).unwrap_or_default();
    abort_on_panic(|| {
        // SAFETY: The caller lends the reports, and gives a callback that takes the context.
        unsafe {
            let reports: Vec<_> = ak::slice_from_raw_parts(reports, report_count)
                .iter()
                .map(|report| PendingReport {
                    name: report.name.to_string_lossy(),
                    website: report.website.as_ref().map(|website| website.to_string_lossy()),
                    is_sending: report.is_sending,
                    could_not_send: report.could_not_send,
                    failed_attempt: report.failed_attempt.as_ref().map(|attempt| FailedAttempt {
                        description: text(&attempt.description),
                        url: attempt.url.as_ref().map(text),
                    }),
                })
                .collect();
            let json = list.rows(&reports).to_string();
            on_json(context, FfiBytes::from_slice(json.as_bytes()));
        }
    });
}
