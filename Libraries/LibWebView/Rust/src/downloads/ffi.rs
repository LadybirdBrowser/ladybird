/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI through which LibWebView's FileDownloader drives the downloads. A call that leads to actions has them
//! performed before it returns. If the performer makes such a call itself, its actions follow the ones that wait.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::io::{Error, ErrorKind, Result};
use std::path::Path;
use std::time::Instant;

use ak::time::UnixDateTime;
use libhttp_rust::header_list::HeaderListView;
use liburl_rust::{RustUrl, Url};

use super::record::Record;
use super::{
    Action, Download, DownloadCredentials, DownloadHistoryScope, DownloadId, DownloadOptions, DownloadResponsePolicy,
    DownloadStatus, Downloads, Host, NewDownload, RequestId, Session, WakeId,
};
use crate::ffi_bytes::{FfiBytes, OnBytes};
use crate::rust_panic::abort_on_panic;
use crate::web_extensions::ffi::FfiHeader;

/// How a file got to its destination.
#[repr(u8)]
pub enum MoveResult {
    Moved,
    /// There is a file already, which may not be replaced.
    DestinationExists,
    Failed,
}

/// What the browser does for the downloads. Only `perform` may make calls that lead to actions.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DownloadsHost {
    pub context: *mut c_void,
    /// Returns false if saving or removing a record failed.
    pub perform: unsafe extern "C" fn(context: *mut c_void, action: &DownloadAction) -> bool,
    pub options: unsafe extern "C" fn(context: *mut c_void) -> DownloadOptions,
    pub should_upgrade_to_https: unsafe extern "C" fn(context: *mut c_void, download: u64, url: &RustUrl) -> bool,
    /// Sets the error code of the system if it fails.
    pub move_file:
        unsafe extern "C" fn(from: FfiBytes, to: FfiBytes, may_replace: bool, error_code: &mut i32) -> MoveResult,
    pub mark_as_downloaded: unsafe extern "C" fn(path: FfiBytes, is_private: bool),
    pub try_remove_record: unsafe extern "C" fn(context: *mut c_void, id: i64) -> bool,
}

fn path_bytes(path: &Path) -> FfiBytes {
    FfiBytes::from_slice(path.as_os_str().as_encoded_bytes())
}

impl Host for DownloadsHost {
    fn options(&self) -> DownloadOptions {
        // SAFETY: The browser gave the callback with its context.
        unsafe { (self.options)(self.context) }
    }

    fn should_upgrade_to_https(&self, id: DownloadId, url: &Url) -> bool {
        unsafe { (self.should_upgrade_to_https)(self.context, id.0, &RustUrl::from_url(url)) }
    }

    fn move_file(&self, from: &Path, to: &Path, may_replace: bool) -> Result<()> {
        let mut error_code = 0;
        // SAFETY: The paths live for the call.
        match unsafe { (self.move_file)(path_bytes(from), path_bytes(to), may_replace, &mut error_code) } {
            MoveResult::Moved => Ok(()),
            MoveResult::DestinationExists => Err(ErrorKind::AlreadyExists.into()),
            MoveResult::Failed => Err(Error::from_raw_os_error(error_code)),
        }
    }

    fn mark_as_downloaded(&self, path: &Path, is_private: bool) {
        // SAFETY: The path lives for the call.
        unsafe { (self.mark_as_downloaded)(path_bytes(path), is_private) };
    }

    fn try_remove_record(&self, id: i64) -> bool {
        // SAFETY: The browser gave the callback with its context.
        unsafe { (self.try_remove_record)(self.context, id) }
    }
}

/// The text, or null if there is none.
fn optional_text(text: Option<&str>) -> FfiBytes {
    text.map_or(
        FfiBytes {
            data: std::ptr::null(),
            length: 0,
        },
        |text| FfiBytes::from_slice(text.as_bytes()),
    )
}

/// # Safety
/// The bytes must live for the call, unless they are null.
unsafe fn read_optional_text(text: FfiBytes) -> Option<String> {
    // SAFETY: The caller lends the bytes.
    (!text.data.is_null()).then(|| unsafe { text.to_string_lossy() })
}

#[repr(C)]
pub struct FfiDownload<'a> {
    pub id: u64,
    pub is_private: bool,
    pub private_session: Option<&'a u64>,
    pub url: RustUrl,
    pub redirected_url: FfiBytes,
    pub destination: FfiBytes,
    pub status: DownloadStatus,
    pub mime_type: FfiBytes,
    pub downloaded_size: u64,
    pub total_size: Option<&'a u64>,
    /// Null if there is none.
    pub error: FfiBytes,
    pub is_detached: bool,
    pub http_error_status: Option<&'a u32>,
    pub failed_to_save: bool,
    pub can_resume: bool,
    pub can_retry: bool,
    pub bytes_per_second: Option<&'a u64>,
    pub is_waiting_to_retry: bool,
    /// In nanoseconds since the Unix epoch.
    pub created_time: i64,
}

impl<'a> From<&'a Download> for FfiDownload<'a> {
    fn from(download: &'a Download) -> Self {
        Self {
            id: download.id.0,
            is_private: download.is_private,
            private_session: download.private_session.as_ref(),
            url: RustUrl::from_url(&download.url),
            redirected_url: optional_text(download.redirected_url.as_ref().map(|url| url.as_str())),
            destination: path_bytes(&download.destination),
            status: download.status,
            mime_type: FfiBytes::from_slice(download.mime_type.as_bytes()),
            downloaded_size: download.downloaded_size,
            total_size: download.total_size.as_ref(),
            error: optional_text(download.error.as_deref()),
            is_detached: download.is_detached,
            http_error_status: download.http_error_status.as_ref(),
            failed_to_save: download.failed_to_save,
            can_resume: download.can_resume,
            can_retry: download.can_retry,
            bytes_per_second: download.bytes_per_second.as_ref(),
            is_waiting_to_retry: download.is_waiting_to_retry,
            created_time: download.created_time.nanoseconds_since_epoch(),
        }
    }
}

/// What the browser saves of a download that can go on in its next run.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DownloadRecord {
    pub id: i64,
    pub url: FfiBytes,
    pub display_url: FfiBytes,
    pub destination: FfiBytes,
    pub temporary_destination: FfiBytes,
    pub total_size: i64,
    /// Empty if there is none.
    pub etag: FfiBytes,
    pub last_modified: FfiBytes,
    /// In a form that only the downloads read.
    pub segments: FfiBytes,
    /// In milliseconds since the Unix epoch.
    pub created_time: i64,
    pub can_restart_from_zero: bool,
    pub may_replace_destination: bool,
    pub credentials: DownloadCredentials,
    pub retry_credentials: DownloadCredentials,
    pub can_retry: bool,
}

impl From<&Record> for DownloadRecord {
    fn from(record: &Record) -> Self {
        let text = |text: &str| FfiBytes::from_slice(text.as_bytes());
        Self {
            id: record.id,
            url: text(&record.url),
            display_url: text(&record.display_url),
            destination: path_bytes(&record.destination),
            temporary_destination: path_bytes(&record.temporary_path),
            total_size: record.total_size,
            etag: text(&record.etag),
            last_modified: text(&record.last_modified),
            segments: text(&record.segments),
            created_time: record.created_time.milliseconds_since_epoch(),
            can_restart_from_zero: record.can_restart_from_zero,
            may_replace_destination: record.may_replace_destination,
            credentials: record.credentials,
            retry_credentials: record.retry_credentials.unwrap_or(record.credentials),
            can_retry: record.retry_credentials.is_some(),
        }
    }
}

/// See `Action`. What it lends lives for the call.
#[repr(C, u8)]
pub enum DownloadAction<'a> {
    StartRequest {
        download: u64,
        request: u64,
        segment_index: u32,
        url: RustUrl,
        includes_credentials: bool,
        /// Null for a request for the whole file.
        range: FfiBytes,
        /// Null if there is no such header.
        if_range: FfiBytes,
    },
    StopRequest(u64),
    ResumeBody(u64),
    WakeAfter {
        wake: u64,
        milliseconds: i64,
    },
    Added(FfiDownload<'a>),
    Updated(FfiDownload<'a>),
    Removed {
        download: u64,
        is_private: bool,
    },
    Ended {
        download: u64,
        downloaded_size: u64,
        /// Null if the download is complete.
        error: FfiBytes,
        came_with_one_response: bool,
    },
    Forgotten(u64),
    DetachedDownloadsChanged,
    SaveRecord(DownloadRecord),
    RemoveRecord(i64),
}

impl<'a> From<&'a Action> for DownloadAction<'a> {
    fn from(action: &'a Action) -> Self {
        match action {
            Action::StartRequest(request) => Self::StartRequest {
                download: request.download.0,
                request: request.request.0,
                segment_index: request.segment_index,
                url: RustUrl::from_url(&request.url),
                includes_credentials: request.includes_credentials,
                range: optional_text(request.range.as_deref()),
                if_range: optional_text(request.if_range.as_deref()),
            },
            Action::StopRequest(request) => Self::StopRequest(request.0),
            Action::ResumeBody(request) => Self::ResumeBody(request.0),
            Action::WakeAfter(wake, delay) => Self::WakeAfter {
                wake: wake.0,
                milliseconds: delay.as_millis() as i64,
            },
            Action::Added(download) => Self::Added(download.into()),
            Action::Updated(download) => Self::Updated(download.into()),
            &Action::Removed { download, is_private } => Self::Removed {
                download: download.0,
                is_private,
            },
            Action::Ended {
                download,
                downloaded_size,
                error,
                came_with_one_response,
            } => Self::Ended {
                download: download.0,
                downloaded_size: *downloaded_size,
                error: optional_text(error.as_deref()),
                came_with_one_response: *came_with_one_response,
            },
            Action::Forgotten(download) => Self::Forgotten(download.0),
            Action::DetachedDownloadsChanged => Self::DetachedDownloadsChanged,
            Action::SaveRecord(record) => Self::SaveRecord(record.into()),
            &Action::RemoveRecord(id) => Self::RemoveRecord(id),
        }
    }
}

pub struct FfiDownloads {
    downloads: RefCell<Downloads>,
    host: DownloadsHost,
    is_performing: Cell<bool>,
    /// Those that `webview_downloads_restore()` will take.
    records: RefCell<Vec<Record>>,
}

impl FfiDownloads {
    fn handle<R>(&self, event: impl FnOnce(&mut Downloads) -> R) -> R {
        abort_on_panic(|| {
            let result = {
                let mut downloads = self.downloads.borrow_mut();
                downloads.set_now(Instant::now());
                event(&mut downloads)
            };
            if !self.is_performing.replace(true) {
                loop {
                    // NB: The downloads are not borrowed while an action is performed, as that can lead to more calls.
                    let action = self.downloads.borrow_mut().next_action();
                    let Some(action) = action else { break };
                    // SAFETY: The browser gave the callback with its context.
                    if unsafe { (self.host.perform)(self.host.context, &(&action).into()) } {
                        self.downloads.borrow_mut().did_perform(&action);
                    }
                }
                self.is_performing.set(false);
            }
            result
        })
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn webview_downloads_create(host: DownloadsHost) -> *mut FfiDownloads {
    abort_on_panic(|| {
        Box::into_raw(Box::new(FfiDownloads {
            downloads: RefCell::new(Downloads::new(Box::new(host))),
            host,
            is_performing: Cell::new(false),
            records: RefCell::default(),
        }))
    })
}

/// # Safety
/// `downloads` must come from `webview_downloads_create()`, not be used again, and not be performing an action.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_downloads_destroy(downloads: *mut FfiDownloads) {
    // SAFETY: The caller gives back what Box::into_raw() returned.
    abort_on_panic(|| drop(unsafe { Box::from_raw(downloads) }));
}

/// See `NewDownload`.
#[repr(C)]
pub struct FfiNewDownload<'a> {
    pub url: RustUrl,
    pub destination: FfiBytes,
    pub temporary_directory: FfiBytes,
    pub is_private: bool,
    pub private_session: Option<&'a u64>,
    pub session_has_ended: bool,
    pub total_size: Option<&'a u64>,
    pub may_replace_destination: bool,
    pub can_issue_own_requests: bool,
    pub response_policy: DownloadResponsePolicy,
    pub can_restart_from_zero: bool,
    pub retry_credentials: Option<&'a DownloadCredentials>,
    /// Null if the download has not failed.
    pub failure: FfiBytes,
}

/// Lists a download, and makes its temporary file. Returns its ID.
///
/// # Safety
/// The URL must be valid, and the bytes must live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_downloads_add(downloads: &FfiDownloads, download: &FfiNewDownload) -> u64 {
    // SAFETY: The caller lends the URL and the bytes.
    let new = abort_on_panic(|| unsafe {
        NewDownload {
            url: download.url.to_url(),
            destination: download.destination.to_path(),
            temporary_directory: (!download.temporary_directory.as_slice().is_empty())
                .then(|| download.temporary_directory.to_path()),
            is_private: download.is_private,
            private_session: download.private_session.map(|&id| Session {
                id,
                has_ended: download.session_has_ended,
            }),
            total_size: download.total_size.copied(),
            may_replace_destination: download.may_replace_destination,
            can_issue_own_requests: download.can_issue_own_requests,
            response_policy: download.response_policy,
            can_restart_from_zero: download.can_restart_from_zero,
            retry_credentials: download.retry_credentials.copied(),
            failure: read_optional_text(download.failure),
        }
    });
    downloads.handle(|downloads| downloads.add(new).0)
}

/// Takes a response that the browser has for the download. What comes of it is reported as that of the request whose ID
/// this returns, which is zero if the download has ended.
#[unsafe(no_mangle)]
pub extern "C" fn webview_downloads_adopt_response(downloads: &FfiDownloads, download: u64) -> u64 {
    downloads.handle(|downloads| {
        downloads
            .adopt_response(DownloadId(download))
            .map_or(0, |request| request.0)
    })
}

struct LentHeaders<'a>(&'a [FfiHeader]);

impl HeaderListView for LentHeaders<'_> {
    fn header_pairs(&self) -> impl Iterator<Item = (&[u8], &[u8])> {
        let headers = self.0.iter();
        // SAFETY: Whoever lent the headers lent their bytes with them.
        headers.map(|header| unsafe { (header.name.as_slice(), header.value.as_slice()) })
    }
}

/// `status` is null if the response has none, and `reason_phrase` is null if it has none.
///
/// # Safety
/// `headers` must point to `header_count` headers. They and the reason phrase must lend their bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_downloads_did_receive_headers(
    downloads: &FfiDownloads,
    download: u64,
    request: u64,
    headers: *const FfiHeader,
    header_count: usize,
    status: Option<&u32>,
    reason_phrase: FfiBytes,
    comes_from_network: bool,
) {
    downloads.handle(|downloads| {
        // SAFETY: The caller lends the headers and the reason phrase.
        let (headers, reason_phrase) = unsafe {
            (
                LentHeaders(ak::slice_from_raw_parts(headers, header_count)),
                read_optional_text(reason_phrase),
            )
        };
        downloads.did_receive_headers(
            DownloadId(download),
            RequestId(request),
            &headers,
            status.copied(),
            reason_phrase.as_deref(),
            comes_from_network,
        );
    });
}

/// `request` is zero for bytes that the browser has without a request.
///
/// # Safety
/// `bytes` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_downloads_did_receive_data(
    downloads: &FfiDownloads,
    download: u64,
    request: u64,
    bytes: FfiBytes,
) {
    let request = (request != 0).then_some(RequestId(request));
    // SAFETY: The caller lends the bytes.
    let bytes = unsafe { bytes.as_slice() };
    downloads.handle(|downloads| downloads.did_receive_data(DownloadId(download), request, bytes));
}

/// `network_error` is null if there was none.
///
/// # Safety
/// `network_error` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_downloads_did_finish_request(
    downloads: &FfiDownloads,
    download: u64,
    request: u64,
    delivered_size: u64,
    network_error: FfiBytes,
) {
    downloads.handle(|downloads| {
        // SAFETY: The caller lends the bytes.
        let network_error = unsafe { read_optional_text(network_error) };
        downloads.did_finish_request(
            DownloadId(download),
            RequestId(request),
            delivered_size,
            network_error.as_deref(),
        );
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn webview_downloads_did_wake(downloads: &FfiDownloads, wake: u64) {
    downloads.handle(|downloads| downloads.did_wake(WakeId(wake)));
}

#[repr(u8)]
#[derive(Clone, Copy)]
pub enum DownloadCommand {
    /// Requests the file of a download that was just added.
    Request,
    /// All of the file was received.
    Finish,
    Pause,
    Resume,
    Cancel,
    RemoveInactive,
}

/// Does nothing if the state of the download does not allow it.
#[unsafe(no_mangle)]
pub extern "C" fn webview_downloads_command(downloads: &FfiDownloads, command: DownloadCommand, download: u64) {
    let id = DownloadId(download);
    downloads.handle(|downloads| match command {
        DownloadCommand::Request => downloads.request(id),
        DownloadCommand::Finish => downloads.finish(id),
        DownloadCommand::Pause => downloads.pause(id),
        DownloadCommand::Resume => downloads.resume(id),
        DownloadCommand::Cancel => downloads.cancel(id),
        DownloadCommand::RemoveInactive => downloads.remove_inactive(id),
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn webview_downloads_retry(downloads: &FfiDownloads, download: u64, session_has_ended: bool) {
    downloads.handle(|downloads| downloads.retry(DownloadId(download), session_has_ended));
}

/// # Safety
/// `error` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_downloads_fail(downloads: &FfiDownloads, download: u64, error: FfiBytes) {
    // SAFETY: The caller lends the bytes.
    downloads.handle(|downloads| downloads.fail(DownloadId(download), unsafe { error.to_string_lossy() }));
}

#[unsafe(no_mangle)]
pub extern "C" fn webview_downloads_pause_all(downloads: &FfiDownloads) {
    downloads.handle(Downloads::pause_all);
}

#[unsafe(no_mangle)]
pub extern "C" fn webview_downloads_cancel_unresumable(downloads: &FfiDownloads) {
    downloads.handle(Downloads::cancel_unresumable);
}

/// Discards the downloads of the private session, or all private ones if it is null.
#[unsafe(no_mangle)]
pub extern "C" fn webview_downloads_discard_private(
    downloads: &FfiDownloads,
    session: Option<&u64>,
    session_has_ended: bool,
) {
    let session = session.map(|&id| Session {
        id,
        has_ended: session_has_ended,
    });
    downloads.handle(|downloads| downloads.discard_private(session));
}

/// `since` is in nanoseconds since the Unix epoch. Returns false if any record could not be removed.
#[unsafe(no_mangle)]
pub extern "C" fn webview_downloads_remove_inactive_created_since(
    downloads: &FfiDownloads,
    since: i64,
    scope: DownloadHistoryScope,
) -> bool {
    let since = UnixDateTime::from_nanoseconds_since_epoch(since);
    downloads.handle(|downloads| downloads.remove_inactive_created_since(since, scope))
}

/// Whether a download goes on without the windows of its session.
#[unsafe(no_mangle)]
pub extern "C" fn webview_downloads_has_detached(downloads: &FfiDownloads) -> bool {
    abort_on_panic(|| downloads.downloads.borrow().has_detached())
}

/// Hands `on_download` the download with the ID, or all if it is null.
///
/// # Safety
/// `on_download` must accept `context`, and not make a call that leads to actions.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_downloads_look_at(
    downloads: &FfiDownloads,
    download: Option<&u64>,
    context: *mut c_void,
    on_download: unsafe extern "C" fn(context: *mut c_void, download: &FfiDownload),
) {
    abort_on_panic(|| {
        let downloads = downloads.downloads.borrow();
        for listed in downloads
            .all()
            .filter(|listed| download.is_none_or(|&id| id == listed.id.0))
        {
            // SAFETY: The caller gives a callback that takes the context.
            unsafe { on_download(context, &listed.into()) };
        }
    });
}

/// Hands `on_segment` the segments of a download that is split, in the order of the file.
///
/// # Safety
/// `on_segment` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_downloads_segments(
    downloads: &FfiDownloads,
    download: u64,
    context: *mut c_void,
    on_segment: unsafe extern "C" fn(context: *mut c_void, start_offset: u64, end_offset: u64, next_offset: u64),
) {
    abort_on_panic(|| {
        for (start, end, next) in downloads.downloads.borrow().segments(DownloadId(download)) {
            // SAFETY: The caller gives a callback that takes the context.
            unsafe { on_segment(context, start, end, next) };
        }
    });
}

/// Takes in a record of an earlier run, for `webview_downloads_restore()`.
///
/// # Safety
/// The record must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_downloads_read_record(downloads: &FfiDownloads, record: &DownloadRecord) {
    // SAFETY: The caller lends the bytes.
    abort_on_panic(|| unsafe {
        downloads.records.borrow_mut().push(Record {
            id: record.id,
            url: record.url.to_string_lossy(),
            display_url: record.display_url.to_string_lossy(),
            destination: record.destination.to_path(),
            temporary_path: record.temporary_destination.to_path(),
            total_size: record.total_size,
            etag: record.etag.to_string_lossy(),
            last_modified: record.last_modified.to_string_lossy(),
            segments: record.segments.to_string_lossy(),
            created_time: UnixDateTime::from_milliseconds_since_epoch(record.created_time),
            can_restart_from_zero: record.can_restart_from_zero,
            may_replace_destination: record.may_replace_destination,
            credentials: record.credentials,
            retry_credentials: record.can_retry.then_some(record.retry_credentials),
        });
    });
}

/// Lists the downloads of the records that were read, and has records saved from here on. `highest_id` is that of all
/// records there are.
#[unsafe(no_mangle)]
pub extern "C" fn webview_downloads_restore(downloads: &FfiDownloads, highest_id: u64) {
    let records = downloads.records.take();
    downloads.handle(|downloads| downloads.restore(records, highest_id));
}

/// Hands `on_path` a free path in the directory for a file with the name, which must have been sanitized.
///
/// # Safety
/// The arguments must lend their bytes for the call, and `on_path` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_downloads_free_destination(
    downloads: &FfiDownloads,
    directory: FfiBytes,
    name: FfiBytes,
    context: *mut c_void,
    on_path: OnBytes,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let (directory, name) = unsafe { (directory.to_path(), name.to_path()) };
        let path = downloads.downloads.borrow().free_destination(&directory, &name);
        // SAFETY: The caller gives a callback that takes the context.
        unsafe { on_path(context, path_bytes(&path)) };
    });
}
