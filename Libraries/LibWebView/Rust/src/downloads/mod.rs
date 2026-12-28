/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The downloads of the browser, with their files. The browser gives them events, and performs the actions that these
//! lead to, in their order: it makes the requests, waits, keeps the records and tells its observers.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{Result, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ak::time::UnixDateTime;
use libhttp_rust::header_list::HeaderListView;
use liburl_rust::{BasicParseOptions, Url, basic_parse};
use libwebcommon_rust::fetch::mime::extract_mime_type;

use files::MustBeNew;
use ranges::{MINIMUM_SEGMENT_SIZE, RangeValidator};
use record::Record;

pub mod ffi;
mod files;
mod ranges;
mod record;
#[cfg(test)]
mod tests;

const MAXIMUM_CONNECTIONS: u32 = 16;
const MAXIMUM_REDIRECTS: u32 = 20;
const MAXIMUM_SEGMENT_RETRIES: u8 = 5;
const MAXIMUM_RESTARTS: u8 = 1;
const MAXIMUM_RETRY_DELAY: Duration = Duration::from_secs(60);

const STALL_CHECK_INTERVAL: Duration = Duration::from_secs(1);
const STALL_TIMEOUT: Duration = Duration::from_secs(5);
const MAXIMUM_STALL_RESTARTS: u8 = 4;

const PROGRESS_UPDATE_INTERVAL: Duration = Duration::from_millis(100);
const SAVE_INTERVAL: Duration = Duration::from_secs(1);
const RATE_SAMPLE_INTERVAL: Duration = Duration::from_millis(500);
const RATE_SAMPLE_WEIGHT: f64 = 0.3;

/// A partial file may be ahead of the offsets we recorded for it. The bytes we wrote last are only in the page cache
/// until the operating system gets around to them, so a machine that lost power has fewer of them than we think.
/// Downloading the tail end of each segment again costs nothing, as writing a byte range twice produces the same file
/// either way.
const RESUME_REWIND_MARGIN: u64 = 1024 * 1024;

/// The end of a segment that lasts until the response does.
const UNBOUNDED: u64 = u64::MAX;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DownloadId(pub u64);

/// A request that belongs to a segment of a download. A segment only listens to its latest one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RequestId(pub u64);

/// Something that is to be done later. It is forgotten if it is not needed anymore by then.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct WakeId(pub u64);

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DownloadStatus {
    InProgress,
    Paused,
    Completed,
    Canceled,
    Failed,
}

impl DownloadStatus {
    fn is_active(self) -> bool {
        matches!(self, Self::InProgress | Self::Paused)
    }
}

/// How a download handles the HTTP response for the whole file.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DownloadResponsePolicy {
    Default,
    /// The downloads API rejects empty responses (204 and 205) as well as errors.
    RequireContent,
    /// The extension requested the response body even for an HTTP error.
    AllowErrors,
}

/// Which requests of a download carry cookies and other credentials.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DownloadCredentials {
    Omit,
    SameOrigin,
    Include,
}

/// Settings can clear every session. An extension can include only the selected
/// private session. The downloads list shows either regular or private downloads.
#[repr(C, u8)]
#[derive(Clone, Copy)]
pub enum DownloadHistoryScope {
    Regular,
    Private,
    All,
    RegularAndPrivateSession { id: u64 },
}

impl DownloadHistoryScope {
    fn includes(self, download: &Download) -> bool {
        match self {
            Self::Regular => !download.is_private,
            Self::Private => download.is_private,
            Self::All => true,
            Self::RegularAndPrivateSession { id } => !download.is_private || download.private_session == Some(id),
        }
    }
}

/// What the user can set.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DownloadOptions {
    pub maximum_connections: u32,
    pub splits_without_validators: bool,
    pub restarts_stalled_connections: bool,
}

/// What the downloads ask of the browser while they handle an event.
pub trait Host {
    fn options(&self) -> DownloadOptions;
    fn should_upgrade_to_https(&self, id: DownloadId, url: &Url) -> bool;
    /// Fails with `AlreadyExists` if there is a file at the destination that may not be replaced.
    fn move_file(&self, from: &Path, to: &Path, may_replace: bool) -> Result<()>;
    /// The operating system checks a file before it is first opened, as long as the file carries the mark that browsers
    /// give their downloads.
    fn mark_as_downloaded(&self, path: &Path, is_private: bool);
    /// Removes a resumable download's record before forgetting its history entry.
    fn try_remove_record(&self, id: i64) -> bool;
}

/// The private session that a download belongs to.
#[derive(Clone, Copy)]
pub struct Session {
    pub id: u64,
    /// Whether its last window is gone. The browser keeps the session for the transfers that go on without one.
    pub has_ended: bool,
}

pub struct NewDownload {
    pub url: Url,
    pub destination: PathBuf,
    /// The downloads directory, if the destination has subdirectories supplied by an extension.
    pub temporary_directory: Option<PathBuf>,
    pub is_private: bool,
    /// Private downloads that belong to no window have none.
    pub private_session: Option<Session>,
    pub total_size: Option<u64>,
    /// Whether the user chose to replace a file at the destination. A download never replaces any other file.
    pub may_replace_destination: bool,
    pub can_issue_own_requests: bool,
    pub response_policy: DownloadResponsePolicy,
    pub can_restart_from_zero: bool,
    /// Those of the requests that the download makes of its own. Without it, the user cannot try again.
    pub retry_credentials: Option<DownloadCredentials>,
    /// Why the download failed before any of it was received.
    pub failure: Option<String>,
}

/// What observers get to see of a download.
#[derive(Clone, Debug)]
pub struct Download {
    pub id: DownloadId,
    pub is_private: bool,
    pub private_session: Option<u64>,
    pub url: Url,
    /// The current target after following a redirect. Keep the original URL for display and retries.
    redirected_url: Option<Url>,
    pub destination: PathBuf,
    pub status: DownloadStatus,
    pub mime_type: String,
    pub downloaded_size: u64,
    pub total_size: Option<u64>,
    pub error: Option<String>,
    pub http_error_status: Option<u32>,
    pub failed_to_save: bool,
    response_policy: DownloadResponsePolicy,
    /// Whether its private session has ended, so it is not listed anymore.
    pub is_detached: bool,
    pub can_resume: bool,
    pub can_retry: bool,
    pub bytes_per_second: Option<u64>,
    pub is_waiting_to_retry: bool,
    pub created_time: UnixDateTime,
}

impl Download {
    fn effective_url(&self) -> &Url {
        self.redirected_url.as_ref().unwrap_or(&self.url)
    }
}

/// A GET request for a file, or for a part of it.
#[derive(Debug)]
pub struct NewRequest {
    pub download: DownloadId,
    pub request: RequestId,
    pub segment_index: u32,
    pub url: Url,
    pub includes_credentials: bool,
    /// The values of the `Range` and `If-Range` headers.
    pub range: Option<String>,
    pub if_range: Option<String>,
}

#[derive(Debug)]
pub enum Action {
    /// If it cannot be started, the download is to fail.
    StartRequest(NewRequest),
    StopRequest(RequestId),
    /// Lets the body of the response through, which is held back until the headers are checked.
    ResumeBody(RequestId),
    WakeAfter(WakeId, Duration),
    Added(Download),
    Updated(Download),
    Removed {
        download: DownloadId,
        is_private: bool,
    },
    /// Ends what the browser has for the attempt to download the file.
    Ended {
        download: DownloadId,
        downloaded_size: u64,
        error: Option<String>,
        /// Whether all of the file came with one response, which has ended.
        came_with_one_response: bool,
    },
    /// The browser can forget all about the download.
    Forgotten(DownloadId),
    DetachedDownloadsChanged,
    SaveRecord(Record),
    RemoveRecord(i64),
}

enum Wake {
    CheckForStalls(DownloadId),
    ReportProgress(DownloadId),
    RequestSegment {
        download: DownloadId,
        segment_index: usize,
        requests_whole_file: bool,
    },
    ForgetTransfer(DownloadId),
    RemoveDownload(DownloadId),
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum SaveUrgency {
    Throttled,
    Immediate,
}

struct Segment {
    start_offset: u64,
    /// The offset of its last byte.
    end_offset: u64,
    next_offset: u64,

    request: Option<RequestId>,
    request_is_ranged: bool,
    response_is_validated: bool,
    retry_count: u8,
    /// Requests the segment later.
    pending_request: Option<WakeId>,

    last_activity: Instant,
    stall_restart_count: u8,
}

impl Segment {
    fn new(start_offset: u64, end_offset: u64, next_offset: u64, now: Instant) -> Self {
        Self {
            start_offset,
            end_offset,
            next_offset,
            request: None,
            request_is_ranged: false,
            response_is_validated: false,
            retry_count: 0,
            pending_request: None,
            last_activity: now,
            stall_restart_count: 0,
        }
    }

    fn whole_file(now: Instant) -> Self {
        Self::new(0, UNBOUNDED, 0, now)
    }

    fn is_complete(&self) -> bool {
        self.next_offset > self.end_offset
    }

    fn downloaded_size(&self) -> u64 {
        self.next_offset - self.start_offset
    }

    fn remaining_size(&self) -> u64 {
        // NB: An unbounded segment has all the bytes in the world left, and must not wrap around to none.
        if self.end_offset == UNBOUNDED {
            return UNBOUNDED;
        }
        (self.end_offset + 1).saturating_sub(self.next_offset)
    }
}

/// An attempt to download the file.
struct Transfer {
    segments: Vec<Segment>,
    /// None while the download is paused, and once it has ended.
    file: Option<File>,
    /// Where the file is positioned, so that a segment that writes twice in a row does not seek, which is every write of
    /// a download that is not split. None if we do not know, and must seek before writing.
    file_offset: Option<u64>,
    temporary_path: PathBuf,
    last_update: Option<Instant>,
    pending_update: Option<WakeId>,
    last_save: Option<Instant>,

    redirect_count: u32,
    can_issue_own_requests: bool,
    can_restart_from_zero: bool,
    restart_count: u8,
    credentials: DownloadCredentials,
    may_replace_destination: bool,

    /// Of the version of the file that is downloaded, if parts of it can be requested.
    range_validator: Option<RangeValidator>,
    is_segmentation_abandoned: bool,
    is_restored: bool,
    came_with_one_response: bool,

    stall_check: Option<WakeId>,
    rate_sample: Option<(Instant, u64)>,
}

impl Transfer {
    fn new(temporary_path: PathBuf, segments: Vec<Segment>) -> Self {
        Self {
            segments,
            file: None,
            file_offset: None,
            temporary_path,
            last_update: None,
            pending_update: None,
            last_save: None,
            redirect_count: 0,
            can_issue_own_requests: false,
            can_restart_from_zero: false,
            restart_count: 0,
            credentials: DownloadCredentials::Include,
            may_replace_destination: false,
            range_validator: None,
            is_segmentation_abandoned: false,
            is_restored: false,
            came_with_one_response: false,
            stall_check: None,
            rate_sample: None,
        }
    }

    fn downloaded_size(&self) -> u64 {
        self.segments.iter().map(Segment::downloaded_size).sum()
    }

    fn segment_of(&self, request: RequestId) -> Option<usize> {
        self.segments
            .iter()
            .position(|segment| segment.request == Some(request))
    }

    fn write(&mut self, segment_index: usize, bytes: &[u8]) -> Result<()> {
        let segment = &mut self.segments[segment_index];
        let file = self.file.as_mut().expect("a download in progress has its file open");
        // NB: If this fails part way through, we have no idea how much of it landed, so the position is only known again
        //     once it has succeeded outright.
        if self.file_offset.take() != Some(segment.next_offset) {
            file.seek(SeekFrom::Start(segment.next_offset))?;
        }
        file.write_all(bytes)?;
        segment.next_offset += bytes.len() as u64;
        self.file_offset = Some(segment.next_offset);
        Ok(())
    }
}

/// How to download the file again.
#[derive(Clone, Copy)]
struct Retry {
    credentials: DownloadCredentials,
    may_replace_destination: bool,
}

struct Entry {
    download: Download,
    /// Retrying changes the start time, but the previous attempt's record can still be on disk.
    saved_creation_time: Option<UnixDateTime>,
    /// The directory of the partial file, also on retry.
    temporary_directory: PathBuf,
    /// Stays for a turn of the event loop once the download has ended.
    transfer: Option<Transfer>,
    retry: Option<Retry>,
}

pub struct Downloads {
    host: Box<dyn Host>,
    entries: Vec<Entry>,
    next_download: u64,
    /// Shared by requests and wakes.
    last_token: u64,
    wakes: HashMap<WakeId, Wake>,
    actions: VecDeque<Action>,
    keeps_records: bool,
    /// Failed deletions with no entry left in the downloads list. Only regular downloads have records.
    pending_record_removals: Vec<(i64, UnixDateTime)>,
    directories_without_orphans: HashSet<PathBuf>,
    /// When the event that is handled came.
    now: Instant,
}

impl Downloads {
    pub fn new(host: Box<dyn Host>) -> Self {
        Self {
            host,
            entries: Vec::new(),
            next_download: 0,
            last_token: 0,
            wakes: HashMap::new(),
            actions: VecDeque::new(),
            keeps_records: false,
            pending_record_removals: Vec::new(),
            directories_without_orphans: HashSet::new(),
            now: Instant::now(),
        }
    }

    /// Comes before each event.
    pub fn set_now(&mut self, now: Instant) {
        self.now = now;
    }

    pub fn next_action(&mut self) -> Option<Action> {
        self.actions.pop_front()
    }

    // A failed save or removal leaves the previous record in place.
    fn did_perform(&mut self, action: &Action) {
        let (id, created_time) = match action {
            Action::SaveRecord(record) => (record.id, Some(record.created_time)),
            Action::RemoveRecord(id) => (*id, None),
            _ => return,
        };
        if let Some(index) = self.index_of(DownloadId(id as u64)) {
            self.entries[index].saved_creation_time = created_time;
        }
    }

    pub fn all(&self) -> impl Iterator<Item = &Download> {
        self.entries.iter().map(|entry| &entry.download)
    }

    pub fn get(&self, id: DownloadId) -> Option<&Download> {
        self.all().find(|download| download.id == id)
    }

    pub fn has_detached(&self) -> bool {
        self.all()
            .any(|download| download.is_detached && download.status == DownloadStatus::InProgress)
    }

    /// The first, last and next offset of each segment of a download that is split, in the order of the file.
    pub fn segments(&self, id: DownloadId) -> Vec<(u64, u64, u64)> {
        let transfer = self.entries.iter().find(|entry| entry.download.id == id);
        let segments = transfer
            .and_then(|entry| entry.transfer.as_ref())
            .map_or(&[][..], |transfer| &transfer.segments);
        if segments.len() < 2 {
            return Vec::new();
        }
        let mut segments: Vec<_> = segments
            .iter()
            .map(|segment| (segment.start_offset, segment.end_offset, segment.next_offset))
            .collect();
        segments.sort_unstable();
        segments
    }

    /// A path in the directory for a file with the name, which must be one that is safe to use. No file has it, and no
    /// download is about to.
    pub fn free_destination(&self, directory: &Path, name: &Path) -> PathBuf {
        files::free_path_in(directory, name, |path| {
            !path.exists()
                && !self
                    .all()
                    .any(|download| download.status.is_active() && download.destination == path)
        })
    }

    // Starting

    pub fn add(&mut self, new: NewDownload) -> DownloadId {
        let id = DownloadId(self.next_download);
        self.next_download += 1;

        let is_detached = new.private_session.is_some_and(|session| session.has_ended);
        let retry = new
            .retry_credentials
            .filter(|_| !is_detached && has_http_scheme(&new.url))
            .map(|credentials| Retry {
                credentials,
                may_replace_destination: new.may_replace_destination,
            });
        let download = Download {
            id,
            is_private: new.is_private,
            private_session: new.private_session.map(|session| session.id),
            url: new.url,
            redirected_url: None,
            destination: new.destination,
            status: DownloadStatus::InProgress,
            mime_type: String::new(),
            downloaded_size: 0,
            total_size: new.total_size,
            error: None,
            http_error_status: None,
            failed_to_save: false,
            response_policy: new.response_policy,
            is_detached,
            can_resume: false,
            can_retry: false,
            bytes_per_second: None,
            is_waiting_to_retry: false,
            created_time: UnixDateTime::now(),
        };
        if !is_detached {
            self.actions.push_back(Action::Added(download.clone()));
        }
        self.entries.push(Entry {
            temporary_directory: new
                .temporary_directory
                .unwrap_or_else(|| files::directory_of(&download.destination).to_owned()),
            download,
            saved_creation_time: None,
            transfer: None,
            retry,
        });

        if let Some(failure) = new.failure {
            self.fail(id, failure);
        } else if let Some(transfer) = self.open_transfer(id) {
            transfer.can_issue_own_requests = new.can_issue_own_requests;
            transfer.can_restart_from_zero = new.can_restart_from_zero;
            transfer.may_replace_destination = new.may_replace_destination;
            if let Some(credentials) = new.retry_credentials {
                transfer.credentials = credentials;
            }
            if is_detached {
                self.actions.push_back(Action::DetachedDownloadsChanged);
            }
        }
        id
    }

    /// Makes the temporary file. The download fails if that is not possible.
    fn open_transfer(&mut self, id: DownloadId) -> Option<&mut Transfer> {
        let index = self.index_of(id)?;
        let entry = &mut self.entries[index];
        let format = entry.record_format();
        let download = &mut entry.download;
        let opened = files::temporary_path(&entry.temporary_directory, &download.destination, id, format)
            .and_then(|path| Ok((files::open(&path, MustBeNew::Yes)?, path)));
        let (file, temporary_path) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                download.failed_to_save = true;
                self.fail(id, format!("Unable to save downloaded file: {error}"));
                return None;
            }
        };
        self.host.mark_as_downloaded(&temporary_path, download.is_private);

        let segments = vec![Segment::whole_file(self.now)];
        let mut transfer = Transfer::new(temporary_path, segments);
        transfer.file = Some(file);
        let directory = files::directory_of(&transfer.temporary_path).to_owned();
        self.entries[index].transfer = Some(transfer);

        // NB: Reading a folder such as the user's downloads folder can make the system ask the user for permission. The
        //     user has just saved a file to this folder, so this is when to look for what earlier downloads left in it,
        //     rather than when the browser starts.
        if self.keeps_records {
            self.remove_orphans(HashSet::from([directory]));
        }
        self.entries[index].transfer.as_mut()
    }

    /// Requests the file that the browser does not have a response for.
    pub fn request(&mut self, id: DownloadId) {
        self.request_whole_file(id, None);
    }

    /// Has the first segment take the body of a response that the browser has, which then comes as that of the request.
    pub fn adopt_response(&mut self, id: DownloadId) -> Option<RequestId> {
        self.in_progress(id)?;
        let request = RequestId(self.next_token());
        self.attach(id, 0, request);
        Some(request)
    }

    fn attach(&mut self, id: DownloadId, segment_index: usize, request: RequestId) {
        let now = self.now;
        if let Some((_, transfer)) = self.in_progress(id) {
            let segment = &mut transfer.segments[segment_index];
            segment.request = Some(request);
            segment.response_is_validated = false;
            segment.last_activity = now;
        }
    }

    fn prepare_request(&mut self, id: DownloadId, redirect: Option<Url>) -> bool {
        let Some(index) = self.index_of(id) else {
            return false;
        };
        let entry = &mut self.entries[index];
        let download = &mut entry.download;
        let Some(transfer) = &mut entry.transfer else {
            return false;
        };
        if download.status != DownloadStatus::InProgress {
            return false;
        }

        let target = redirect.as_ref().unwrap_or_else(|| download.effective_url());
        let upgrade = target.scheme() == "http" && self.host.should_upgrade_to_https(id, target);
        if !upgrade && redirect.is_none() {
            return true;
        }
        let mut url = redirect.unwrap_or_else(|| download.effective_url().clone());
        if upgrade {
            url.set_scheme("https");
        }
        if transfer.credentials == DownloadCredentials::SameOrigin
            && !url.origin().is_same_origin(&download.effective_url().origin())
        {
            transfer.credentials = DownloadCredentials::Omit;
        }
        download.redirected_url = Some(url);
        if transfer.range_validator.is_some() {
            if transfer.can_restart_from_zero || entry.retry.is_some() {
                self.discard_partial_file(id);
                self.did_update(id);
            } else {
                self.fail(id, "Cannot resume the download from a different origin");
            }
            return false;
        }
        self.did_update(id);
        true
    }

    fn request_whole_file(&mut self, id: DownloadId, redirect: Option<Url>) {
        if !self.prepare_request(id, redirect) {
            return;
        }
        let request = RequestId(self.next_token());
        let Some((download, transfer)) = self.in_progress(id) else {
            return;
        };
        let request = NewRequest {
            download: id,
            request,
            segment_index: 0,
            url: download.effective_url().clone(),
            includes_credentials: transfer.credentials != DownloadCredentials::Omit,
            range: None,
            if_range: None,
        };
        self.start(request);
    }

    fn request_segment(&mut self, id: DownloadId, segment_index: usize) -> bool {
        if !self.prepare_request(id, None) {
            return false;
        }
        let request = RequestId(self.next_token());
        let Some((download, transfer)) = self.in_progress(id) else {
            return false;
        };
        let segment = &mut transfer.segments[segment_index];
        if segment.is_complete() {
            return true;
        }
        segment.request_is_ranged = true;
        let range = if segment.end_offset == UNBOUNDED {
            format!("bytes={}-", segment.next_offset)
        } else {
            format!("bytes={}-{}", segment.next_offset, segment.end_offset)
        };
        let validator = transfer.range_validator.as_ref();
        let request = NewRequest {
            download: id,
            request,
            segment_index: segment_index as u32,
            url: download.effective_url().clone(),
            includes_credentials: transfer.credentials != DownloadCredentials::Omit,
            range: Some(range),
            if_range: validator.and_then(|validator| validator.strongest().map(str::to_owned)),
        };
        self.start(request);
        true
    }

    fn start(&mut self, request: NewRequest) {
        self.attach(request.download, request.segment_index as usize, request.request);
        self.actions.push_back(Action::StartRequest(request));
    }

    fn follow_redirect(&mut self, id: DownloadId, headers: &impl HeaderListView) {
        let Some((download, transfer)) = self.in_progress(id) else {
            return;
        };
        let Some(location) = headers.get(b"Location") else {
            self.fail(
                id,
                "Received a redirect response without a location while downloading file",
            );
            return;
        };
        transfer.redirect_count += 1;
        if transfer.redirect_count > MAXIMUM_REDIRECTS {
            self.fail(id, "Received too many redirects while downloading file");
            return;
        }

        let location = String::from_utf8_lossy(&location);
        let url = basic_parse(&*location, BasicParseOptions::new().base_url(download.effective_url()));
        let Some(url) = url.filter(has_http_scheme) else {
            self.fail(id, "Received an invalid redirect location while downloading file");
            return;
        };
        self.stop_request(id, 0);
        self.request_whole_file(id, Some(url));
    }

    // Responses

    /// `comes_from_network` is false if the response, or a part of it, was in the cache.
    pub fn did_receive_headers(
        &mut self,
        id: DownloadId,
        request: RequestId,
        headers: &impl HeaderListView,
        status: Option<u32>,
        reason_phrase: Option<&str>,
        comes_from_network: bool,
    ) {
        let now = self.now;
        let Some((download, transfer)) = self.in_progress(id) else {
            return;
        };
        let Some(segment_index) = transfer.segment_of(request) else {
            return;
        };
        let segment = &mut transfer.segments[segment_index];
        segment.last_activity = now;
        let is_ranged = segment.request_is_ranged;

        if transfer.can_issue_own_requests && !is_ranged && matches!(status, Some(301 | 302 | 303 | 307 | 308)) {
            self.follow_redirect(id, headers);
            return;
        }

        // An error body can be the file an extension requested, but never a range of that file.
        let policy = if is_ranged {
            DownloadResponsePolicy::Default
        } else {
            download.response_policy
        };
        if let Some(status) = status.filter(|&status| match policy {
            DownloadResponsePolicy::Default => status >= 400,
            DownloadResponsePolicy::RequireContent => matches!(status, 204 | 205) || status >= 400,
            DownloadResponsePolicy::AllowErrors => false,
        }) {
            if is_ranged && status == 416 {
                self.restart_from_zero(id, "The file on the server changed while it was being downloaded");
            } else if policy == DownloadResponsePolicy::Default
                && transfer.can_issue_own_requests
                && matches!(status, 429 | 503)
            {
                self.handle_rate_limit(id, segment_index, headers);
            } else if is_ranged {
                if status < 500 || !self.retry_segment(id, segment_index, Duration::ZERO) {
                    self.abandon_segmentation(id);
                }
            } else {
                download.http_error_status = Some(status);
                let reason = reason_phrase.map_or_else(String::new, |reason| format!(": {reason}"));
                self.fail(
                    id,
                    format!("Received error response code {status} while downloading file{reason}"),
                );
            }
            return;
        }

        download.is_waiting_to_retry = false;

        if is_ranged {
            // NB: Without a validator, the parts could only be requested as the user allowed that.
            let has_range = status == Some(206)
                && ranges::has_requested_range(
                    headers,
                    (segment.next_offset, segment.end_offset),
                    download.total_size,
                    transfer.range_validator.as_ref().unwrap_or(&RangeValidator::default()),
                );
            if has_range {
                segment.response_is_validated = true;
                self.actions.push_back(Action::ResumeBody(request));
                self.redistribute_segments(id);
            } else {
                self.abandon_segmentation(id);
            }
            return;
        }

        // This is the response for the whole file. A later request for a range may omit Content-Type.
        download.mime_type = extract_mime_type(headers)
            .map(|mime| format!("{}/{}", mime.type_(), mime.subtype()))
            .unwrap_or_default();

        if let Some(size) = ranges::total_size(headers) {
            download.total_size = Some(size);
        }

        if transfer.can_issue_own_requests
            && status == Some(200)
            && comes_from_network
            && ranges::supports_ranges(headers)
        {
            // Splitting without validators is opt-in. Resumption still needs an If-Range validator.
            let validator = RangeValidator::of(headers);
            let has_validator = validator.strongest().is_some();
            if has_validator || self.host.options().splits_without_validators {
                let (download, transfer) = self.in_progress(id).expect("nothing ended the download");
                transfer.range_validator = Some(validator);
                download.can_resume = !download.is_detached && has_validator;
                self.split(id);
                self.save(id, SaveUrgency::Immediate);
            }
        }

        let Some((_, transfer)) = self.in_progress(id) else {
            return;
        };
        if transfer.segments[segment_index].request != Some(request) {
            return;
        }
        transfer.segments[segment_index].response_is_validated = true;
        self.actions.push_back(Action::ResumeBody(request));
        self.did_update(id);
    }

    /// Takes bytes of the body of the response to the request or, if there is none, that the browser has of the file.
    pub fn did_receive_data(&mut self, id: DownloadId, request: Option<RequestId>, mut bytes: &[u8]) {
        let now = self.now;
        let Some((download, transfer)) = self.in_progress(id) else {
            return;
        };
        let Some(segment_index) = request.map_or(Some(0), |request| transfer.segment_of(request)) else {
            return;
        };
        let segment = &mut transfer.segments[segment_index];
        segment.last_activity = now;
        segment.stall_restart_count = 0;

        if let Ok(remaining_size) = usize::try_from(segment.remaining_size())
            && bytes.len() > remaining_size
        {
            bytes = &bytes[..remaining_size];
        }
        if bytes.is_empty() {
            return;
        }
        if let Err(error) = transfer.write(segment_index, bytes) {
            download.failed_to_save = true;
            self.fail_or_pause(id, format!("Unable to save downloaded file: {error}"));
            return;
        }
        download.downloaded_size = transfer.downloaded_size();

        if transfer.segments[segment_index].is_complete() {
            self.stop_request(id, segment_index);
            self.redistribute_segments(id);
            self.did_update(id);
            self.finish_if_complete(id);
            return;
        }

        // A server can stop sending data between two updates. In that case the UI and
        // downloads.search() still need to see the last bytes we wrote.
        if let Some(last_update) = transfer.last_update
            && now - last_update < PROGRESS_UPDATE_INTERVAL
        {
            if transfer.pending_update.is_none() {
                let delay = PROGRESS_UPDATE_INTERVAL - (now - last_update);
                let wake = self.wake_after(Wake::ReportProgress(id), delay);
                if let Some((_, transfer)) = self.in_progress(id) {
                    transfer.pending_update = Some(wake);
                }
            }
            return;
        }
        self.report_progress(id);
    }

    fn report_progress(&mut self, id: DownloadId) {
        let now = self.now;
        let Some((download, transfer)) = self.in_progress(id) else {
            return;
        };
        transfer.pending_update = None;
        transfer.last_update = Some(now);
        sample_rate(download, transfer, now);
        self.save(id, SaveUrgency::Throttled);
        self.did_update(id);
    }

    pub fn did_finish_request(
        &mut self,
        id: DownloadId,
        request: RequestId,
        delivered_size: u64,
        network_error: Option<&str>,
    ) {
        let Some((download, transfer)) = self.in_progress(id) else {
            return;
        };
        let Some(segment_index) = transfer.segment_of(request) else {
            return;
        };
        let is_split = transfer.segments.len() > 1;
        let segment = &mut transfer.segments[segment_index];
        segment.request = None;

        if !is_split && !segment.request_is_ranged {
            transfer.came_with_one_response = true;
            download.total_size = Some(delivered_size);
            match network_error {
                Some(error) => self.fail(id, format!("Unable to download file: {error}")),
                None => self.finish(id),
            }
            return;
        }

        if network_error.is_some() || !segment.is_complete() {
            if !self.retry_segment(id, segment_index, Duration::ZERO) {
                self.abandon_segmentation(id);
            }
            return;
        }

        self.save(id, SaveUrgency::Immediate);
        self.did_update(id);
        self.finish_if_complete(id);
    }

    fn handle_rate_limit(&mut self, id: DownloadId, segment_index: usize, headers: &impl HeaderListView) {
        let Some((_, transfer)) = self.in_progress(id) else {
            return;
        };
        transfer.is_segmentation_abandoned = true;
        if transfer.segments.len() > 1 {
            self.abandon_segmentation(id);
            return;
        }

        let retry_count = transfer.segments[segment_index].retry_count;
        let seconds = ranges::retry_after_seconds(headers).unwrap_or(1 << retry_count.min(5));
        let delay = Duration::from_secs(seconds.into()).min(MAXIMUM_RETRY_DELAY);
        if !self.retry_segment(id, segment_index, delay) {
            self.fail(id, "The server is refusing further requests for this file");
            return;
        }

        if let Some((download, transfer)) = self.in_progress(id) {
            download.is_waiting_to_retry = true;
            download.bytes_per_second = None;
            transfer.rate_sample = None;
        }
        self.did_update(id);
    }

    // Segments

    fn split(&mut self, id: DownloadId) {
        let (now, options) = (self.now, self.host.options());
        let Some((download, transfer)) = self.in_progress(id) else {
            return;
        };
        let (Some(total_size), [segment], false) = (
            download.total_size,
            &mut transfer.segments[..],
            transfer.is_segmentation_abandoned,
        ) else {
            return;
        };
        let connections = options.maximum_connections.min(MAXIMUM_CONNECTIONS);
        let plan = ranges::plan_segments(total_size, segment.next_offset, connections);
        let Some((&(first_start, first_end), rest)) = plan.split_first() else {
            return;
        };
        (segment.start_offset, segment.end_offset) = (first_start, first_end);
        let rest = rest.iter().map(|&(start, end)| Segment::new(start, end, start, now));
        transfer.segments.extend(rest);
        if let Some(file) = &transfer.file {
            // NB: The writes make the file as large as it needs to be if this does not.
            file.set_len(total_size).ok();
        }

        for segment_index in 1..plan.len() {
            if !self.request_segment(id, segment_index) {
                return;
            }
        }
        self.watch_for_stalls(id);
    }

    /// Gives a connection that has nothing left to do the second half of what another one has.
    fn redistribute_segments(&mut self, id: DownloadId) {
        let (now, options) = (self.now, self.host.options());
        let Some((_, transfer)) = self.in_progress(id) else {
            return;
        };
        let segments = &mut transfer.segments;
        if transfer.is_segmentation_abandoned || transfer.range_validator.is_none() || segments.len() < 2 {
            return;
        }
        let is_live = |segment: &&Segment| segment.request.is_some() && !segment.is_complete();
        if segments.iter().filter(is_live).count() >= options.maximum_connections.min(MAXIMUM_CONNECTIONS) as usize {
            return;
        }

        // Do not shrink a segment while its current Content-Range is still unvalidated.
        let can_shrink = |segment: &&mut Segment| {
            segment.end_offset != UNBOUNDED && (segment.request.is_none() || segment.response_is_validated)
        };
        let donor = segments
            .iter_mut()
            .filter(can_shrink)
            .rev()
            .max_by_key(|segment| segment.remaining_size());
        let Some(donor) = donor.filter(|donor| donor.remaining_size() >= 2 * MINIMUM_SEGMENT_SIZE) else {
            return;
        };
        let remaining_size = donor.remaining_size();
        let start_offset = donor.next_offset + (remaining_size - remaining_size / 2);
        let end_offset = std::mem::replace(&mut donor.end_offset, start_offset - 1);
        segments.push(Segment::new(start_offset, end_offset, start_offset, now));

        let segment_index = segments.len() - 1;
        self.request_segment(id, segment_index);
        self.save(id, SaveUrgency::Immediate);
    }

    fn watch_for_stalls(&mut self, id: DownloadId) {
        let wake = self.wake_after(Wake::CheckForStalls(id), STALL_CHECK_INTERVAL);
        if let Some((_, transfer)) = self.in_progress(id) {
            transfer.stall_check = Some(wake);
        }
    }

    fn check_for_stalls(&mut self, id: DownloadId, wake: WakeId) {
        let now = self.now;
        let restarts = self.host.options().restarts_stalled_connections;
        let Some((_, transfer)) = self.in_progress(id) else {
            return;
        };
        if transfer.stall_check != Some(wake) || transfer.segments.len() < 2 {
            return;
        }
        self.watch_for_stalls(id);
        if !restarts {
            return;
        }

        for segment_index in 0.. {
            let Some((_, transfer)) = self.in_progress(id) else {
                return;
            };
            let Some(segment) = transfer.segments.get_mut(segment_index) else {
                return;
            };
            if segment.is_complete() || segment.request.is_none() || now - segment.last_activity < STALL_TIMEOUT {
                continue;
            }
            if segment.stall_restart_count >= MAXIMUM_STALL_RESTARTS {
                self.fail_or_pause(id, "The download stalled and could not be revived");
                return;
            }

            let delay = match segment.stall_restart_count {
                0 => Duration::ZERO,
                count => Duration::from_secs(1 << (count - 1)),
            };
            segment.stall_restart_count += 1;
            segment.last_activity = now;
            self.request_segment_after(id, segment_index, false, delay);
        }
    }

    /// Returns false if the segment was requested too often, or needs no request.
    fn retry_segment(&mut self, id: DownloadId, segment_index: usize, delay: Duration) -> bool {
        let Some((_, transfer)) = self.in_progress(id) else {
            return false;
        };
        let segment = &mut transfer.segments[segment_index];
        if segment.is_complete() || segment.retry_count >= MAXIMUM_SEGMENT_RETRIES {
            return false;
        }
        segment.retry_count += 1;
        // NB: The body of a response for the whole file only belongs where the file starts.
        let requests_whole_file = segment_index == 0 && !segment.request_is_ranged && segment.next_offset == 0;
        self.request_segment_after(id, segment_index, requests_whole_file, delay);
        true
    }

    /// Stops the request that the segment has, and makes another.
    fn request_segment_after(
        &mut self,
        id: DownloadId,
        segment_index: usize,
        requests_whole_file: bool,
        delay: Duration,
    ) {
        self.stop_request(id, segment_index);
        if !delay.is_zero() {
            let wake = Wake::RequestSegment {
                download: id,
                segment_index,
                requests_whole_file,
            };
            let wake = self.wake_after(wake, delay);
            if let Some((_, transfer)) = self.in_progress(id) {
                transfer.segments[segment_index].pending_request = Some(wake);
            }
        } else if requests_whole_file {
            self.request_whole_file(id, None);
        } else {
            self.request_segment(id, segment_index);
        }
    }

    /// Goes on with one connection, for the whole file if the first one does not have it.
    fn abandon_segmentation(&mut self, id: DownloadId) {
        self.remove_record(id);
        let Some((download, transfer)) = self.in_progress(id) else {
            return;
        };
        transfer.is_segmentation_abandoned = true;
        transfer.range_validator = None;
        download.can_resume = false;

        let first_segment = &mut transfer.segments[0];
        if first_segment.request.is_none() || first_segment.request_is_ranged {
            self.restart_from_zero(id, "The server would not serve the rest of this file");
            return;
        }
        first_segment.end_offset = last_offset(download.total_size);
        for segment_index in (1..transfer.segments.len()).rev() {
            self.stop_request(id, segment_index);
        }
        if let Some((download, transfer)) = self.in_progress(id) {
            transfer.segments.truncate(1);
            download.downloaded_size = transfer.downloaded_size();
        }
        self.did_update(id);
    }

    fn restart_from_zero(&mut self, id: DownloadId, reason_if_exhausted: &str) {
        let Some((_, transfer)) = self.in_progress(id) else {
            return;
        };
        if !transfer.can_restart_from_zero || transfer.restart_count >= MAXIMUM_RESTARTS {
            self.fail(id, reason_if_exhausted);
            return;
        }
        transfer.restart_count += 1;
        self.discard_partial_file(id);
    }

    fn discard_partial_file(&mut self, id: DownloadId) {
        let now = self.now;
        self.stop_all_requests(id);
        self.remove_record(id);

        let Some((download, transfer)) = self.in_progress(id) else {
            return;
        };
        transfer.segments = vec![Segment::whole_file(now)];
        transfer.range_validator = None;
        download.can_resume = false;
        download.total_size = None;
        download.downloaded_size = 0;
        // NB: Truncating leaves the file positioned wherever it was, so the next write has to seek.
        transfer.file_offset = None;
        if let Some(Err(error)) = transfer.file.as_ref().map(|file| file.set_len(0)) {
            download.failed_to_save = true;
            self.fail(id, format!("Unable to save downloaded file: {error}"));
            return;
        }
        self.request_whole_file(id, None);
    }

    // What the user does

    pub fn pause(&mut self, id: DownloadId) {
        if !self.in_progress(id).is_some_and(|(download, _)| download.can_resume) {
            return;
        }
        self.stop_all_requests(id);
        if let Some((download, transfer)) = self.in_progress(id) {
            transfer.file = None;
            transfer.file_offset = None;
            transfer.rate_sample = None;
            transfer.pending_update = None;
            download.status = DownloadStatus::Paused;
            download.is_waiting_to_retry = false;
        }
        self.save(id, SaveUrgency::Immediate);
        self.did_update(id);
    }

    pub fn resume(&mut self, id: DownloadId) {
        let Some(index) = self.index_of(id) else {
            return;
        };
        let Entry {
            download,
            transfer: Some(transfer),
            ..
        } = &mut self.entries[index]
        else {
            return;
        };
        if download.status != DownloadStatus::Paused {
            return;
        }

        let file = match files::open(&transfer.temporary_path, MustBeNew::No) {
            Ok(file) => file,
            Err(error) => {
                download.failed_to_save = true;
                self.fail(id, format!("Unable to resume downloading file: {error}"));
                return;
            }
        };
        // NB: The file may come from a build that did not mark downloads, or have been created anew by opening it.
        self.host
            .mark_as_downloaded(&transfer.temporary_path, download.is_private);
        let required_size = transfer.segments.iter().map(|segment| segment.next_offset).max();
        let is_usable = file
            .metadata()
            .is_ok_and(|metadata| metadata.len() >= required_size.unwrap_or(0));
        transfer.file = Some(file);
        transfer.file_offset = None;
        download.status = DownloadStatus::InProgress;
        if !is_usable {
            self.restart_from_zero(id, "The partially downloaded file is no longer usable");
            return;
        }

        let is_restored = std::mem::take(&mut transfer.is_restored);
        for segment in &mut transfer.segments {
            if is_restored {
                segment.next_offset -= segment.downloaded_size().min(RESUME_REWIND_MARGIN);
            }
            if segment.end_offset == UNBOUNDED {
                segment.end_offset = last_offset(download.total_size);
            }
            segment.retry_count = 0;
            segment.stall_restart_count = 0;
        }
        transfer.rate_sample = None;
        download.error = None;
        download.http_error_status = None;
        download.failed_to_save = false;
        download.downloaded_size = transfer.downloaded_size();

        let segment_count = transfer.segments.len();
        for segment_index in 0..segment_count {
            if !self.request_segment(id, segment_index) {
                return;
            }
        }
        if segment_count > 1 {
            self.watch_for_stalls(id);
        }
        self.save(id, SaveUrgency::Immediate);
        self.did_update(id);
        self.finish_if_complete(id);
    }

    /// Downloads the file again, unless its private session has ended.
    pub fn retry(&mut self, id: DownloadId, session_has_ended: bool) {
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.download.id == id) else {
            return;
        };
        // NB: The attempt that ended is there until the next turn of the event loop.
        let (true, None, Some(retry)) = (entry.download.can_retry, &entry.transfer, entry.retry) else {
            return;
        };
        let download = &mut entry.download;
        download.status = DownloadStatus::InProgress;
        download.downloaded_size = 0;
        download.redirected_url = None;
        download.total_size = None;
        download.error = None;
        download.http_error_status = None;
        download.failed_to_save = false;
        download.can_resume = false;
        download.can_retry = false;
        download.bytes_per_second = None;
        download.is_waiting_to_retry = false;
        download.created_time = UnixDateTime::now();
        if session_has_ended {
            entry.retry = None;
        }
        self.did_update(id);

        if session_has_ended {
            self.fail(id, "The browsing session has ended");
        } else if let Some(transfer) = self.open_transfer(id) {
            transfer.can_issue_own_requests = true;
            transfer.can_restart_from_zero = true;
            transfer.credentials = retry.credentials;
            transfer.may_replace_destination = retry.may_replace_destination;
            self.request_whole_file(id, None);
        }
    }

    pub fn cancel(&mut self, id: DownloadId) {
        self.end(id, DownloadStatus::Canceled, None);
    }

    pub fn pause_all(&mut self) {
        for id in self.ids_where(|download| download.can_resume) {
            self.pause(id);
        }
    }

    /// Cancels the downloads that cannot go on in the next run of the browser.
    pub fn cancel_unresumable(&mut self) {
        // NB: Private partial files cannot be restored.
        for id in self.ids_where(|download| {
            download.status == DownloadStatus::InProgress && (download.is_private || !download.can_resume)
        }) {
            self.cancel(id);
        }
    }

    // Ending

    pub fn fail(&mut self, id: DownloadId, error: impl Into<String>) {
        self.end(id, DownloadStatus::Failed, Some(error.into()));
    }

    /// Keeps what is there of the file, if the download can go on later.
    fn fail_or_pause(&mut self, id: DownloadId, error: impl Into<String>) {
        self.pause(id);
        match self.get_mut(id) {
            Some(download) if download.status == DownloadStatus::Paused => {
                download.error = Some(error.into());
                self.did_update(id);
            }
            _ => self.fail(id, error),
        }
    }

    fn end(&mut self, id: DownloadId, status: DownloadStatus, error: Option<String>) {
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.download.id == id) else {
            return;
        };
        if !entry.download.status.is_active() {
            return;
        }
        entry.download.status = status;
        entry.download.error = error;
        entry.download.can_retry = entry.retry.is_some();
        if let Some(transfer) = &mut entry.transfer {
            // NB: Windows does not remove a file that is open.
            transfer.file = None;
            // NB: A file that cannot be removed is an orphan, which is removed later.
            std::fs::remove_file(&transfer.temporary_path).ok();
        }
        self.stop_all_requests(id);
        self.remove_record(id);
        self.did_end(id);
    }

    fn finish_if_complete(&mut self, id: DownloadId) {
        if self
            .in_progress(id)
            .is_some_and(|(_, transfer)| transfer.segments.iter().all(Segment::is_complete))
        {
            self.finish(id);
        }
    }

    /// All of the file is there.
    pub fn finish(&mut self, id: DownloadId) {
        let Some(index) = self.index_of(id) else {
            return;
        };
        let Entry {
            download,
            transfer: Some(transfer),
            ..
        } = &mut self.entries[index]
        else {
            return;
        };
        if download.status != DownloadStatus::InProgress {
            return;
        }

        // NB: Windows does not rename a file that is open.
        transfer.file = None;
        let may_replace = transfer.may_replace_destination;
        let moved = files::move_to_destination(&transfer.temporary_path, &download.destination, |from, to| {
            self.host.move_file(from, to, may_replace)
        });
        match moved {
            Ok(destination) => download.destination = destination,
            Err(error) => {
                download.failed_to_save = true;
                self.fail(id, format!("Unable to save downloaded file: {error}"));
                return;
            }
        }
        download.status = DownloadStatus::Completed;
        download.bytes_per_second = None;
        download.total_size.get_or_insert(download.downloaded_size);
        self.stop_all_requests(id);
        self.remove_record(id);
        self.did_end(id);
    }

    fn did_end(&mut self, id: DownloadId) {
        let Some(index) = self.index_of(id) else {
            return;
        };
        self.did_update(id);
        let Entry { download, transfer, .. } = &self.entries[index];
        if download.is_detached {
            self.actions.push_back(Action::DetachedDownloadsChanged);
        }
        let is_detached = download.is_detached;
        if let Some(transfer) = transfer {
            self.actions.push_back(Action::Ended {
                download: id,
                downloaded_size: download.downloaded_size,
                error: match download.status {
                    DownloadStatus::Completed => None,
                    _ => Some(
                        download
                            .error
                            .clone()
                            .unwrap_or_else(|| "Download was canceled".to_owned()),
                    ),
                },
                came_with_one_response: transfer.came_with_one_response,
            });
            self.wake_after(Wake::ForgetTransfer(id), Duration::ZERO);
        }
        if is_detached {
            self.wake_after(Wake::RemoveDownload(id), Duration::ZERO);
        }
    }

    // Removing

    pub fn remove_inactive(&mut self, id: DownloadId) {
        if let Some(index) = self.index_of(id)
            && !self.entries[index].download.status.is_active()
        {
            self.remove(index);
        }
    }

    /// Removes finished downloads in the selected sessions, leaving the files alone.
    pub fn remove_inactive_created_since(&mut self, since: UnixDateTime, scope: DownloadHistoryScope) -> bool {
        let mut success = true;
        if !matches!(scope, DownloadHistoryScope::Private) {
            self.pending_record_removals.retain(|&(id, created_time)| {
                if created_time < since {
                    return true;
                }
                let removed = self.host.try_remove_record(id);
                success &= removed;
                !removed
            });
        }
        for index in (0..self.entries.len()).rev() {
            let entry = &self.entries[index];
            let download = &entry.download;
            if download.status.is_active() || !scope.includes(download) {
                continue;
            }
            let remove_entry = download.created_time >= since;
            if !remove_entry && entry.saved_creation_time.is_none_or(|time| time < since) {
                continue;
            }

            // Ending the transfer normally removes its record. If that failed, keep the entry
            // until deletion succeeds so a retry can find it and we only notify listeners once.
            if self.keeps_records
                && !download.is_private
                && let Ok(id) = i64::try_from(download.id.0)
                && !self.host.try_remove_record(id)
            {
                success = false;
                continue;
            }
            if remove_entry {
                self.forget(index);
            } else {
                self.entries[index].saved_creation_time = None;
            }
        }
        success
    }

    /// Leaves no record of the downloads of a private session, or of any, for the next one. A transfer goes on without
    /// the windows of its session.
    pub fn discard_private(&mut self, session: Option<Session>) {
        let ids = self.ids_where(|download| {
            download.is_private && session.is_none_or(|session| download.private_session == Some(session.id))
        });
        for id in ids.into_iter().rev() {
            let Some(index) = self.index_of(id) else {
                continue;
            };
            let entry = &mut self.entries[index];
            entry.retry = None;
            let download = &mut entry.download;
            if session.is_some_and(|session| session.has_ended)
                && download.status == DownloadStatus::InProgress
                && entry.transfer.is_some()
            {
                download.is_detached = true;
                // No window can resume the transfer once it leaves the downloads list.
                download.can_resume = false;
                self.actions.push_back(Action::DetachedDownloadsChanged);
                self.actions.push_back(Action::Removed {
                    download: id,
                    is_private: true,
                });
                continue;
            }
            self.cancel(id);
            self.remove(index);
        }
    }

    fn remove(&mut self, index: usize) {
        let download = &self.entries[index].download;
        if self.keeps_records
            && !download.is_private
            && let Ok(id) = i64::try_from(download.id.0)
        {
            let created_time = self.entries[index].saved_creation_time.unwrap_or(download.created_time);
            self.remove_record_without_entry(id, created_time);
        }
        self.forget(index);
    }

    fn forget(&mut self, index: usize) {
        let Download {
            id,
            is_private,
            is_detached,
            ..
        } = self.entries.remove(index).download;
        if !is_detached {
            self.actions.push_back(Action::Removed {
                download: id,
                is_private,
            });
        }
        self.actions.push_back(Action::Forgotten(id));
    }

    fn remove_orphans(&mut self, mut directories: HashSet<PathBuf>) {
        directories.retain(|directory| self.directories_without_orphans.insert(directory.clone()));
        let paths_in_use = self.entries.iter().filter_map(|entry| entry.transfer.as_ref());
        let paths_in_use = paths_in_use.map(|transfer| transfer.temporary_path.clone()).collect();
        files::remove_orphans(&directories, &paths_in_use);
    }

    // Later

    fn wake_after(&mut self, wake: Wake, delay: Duration) -> WakeId {
        let id = WakeId(self.next_token());
        self.wakes.insert(id, wake);
        self.actions.push_back(Action::WakeAfter(id, delay));
        id
    }

    /// The time that `WakeAfter` gave has passed.
    pub fn did_wake(&mut self, id: WakeId) {
        match self.wakes.remove(&id) {
            None => {}
            Some(Wake::CheckForStalls(download)) => self.check_for_stalls(download, id),
            Some(Wake::ReportProgress(download)) => {
                if self
                    .in_progress(download)
                    .is_some_and(|(_, transfer)| transfer.pending_update == Some(id))
                {
                    self.report_progress(download);
                }
            }
            Some(Wake::RequestSegment {
                download,
                segment_index,
                requests_whole_file,
            }) => {
                if let Some((_, transfer)) = self.in_progress(download)
                    && let Some(segment) = transfer.segments.get_mut(segment_index)
                    && segment.pending_request == Some(id)
                {
                    segment.pending_request = None;
                    if requests_whole_file {
                        self.request_whole_file(download, None);
                    } else {
                        self.request_segment(download, segment_index);
                    }
                }
            }
            Some(Wake::ForgetTransfer(download)) => {
                if let Some(index) = self.index_of(download) {
                    self.entries[index].transfer = None;
                }
            }
            Some(Wake::RemoveDownload(download)) => self.remove_inactive(download),
        }
    }

    // Helpers

    fn next_token(&mut self) -> u64 {
        self.last_token += 1;
        self.last_token
    }

    fn index_of(&self, id: DownloadId) -> Option<usize> {
        self.entries.iter().position(|entry| entry.download.id == id)
    }

    fn get_mut(&mut self, id: DownloadId) -> Option<&mut Download> {
        let index = self.index_of(id)?;
        Some(&mut self.entries[index].download)
    }

    /// The download and its transfer, while it is in progress.
    fn in_progress(&mut self, id: DownloadId) -> Option<(&mut Download, &mut Transfer)> {
        let index = self.index_of(id)?;
        let Entry { download, transfer, .. } = &mut self.entries[index];
        (download.status == DownloadStatus::InProgress).then_some((download, transfer.as_mut()?))
    }

    fn ids_where(&self, matches: impl Fn(&Download) -> bool) -> Vec<DownloadId> {
        let matching = self.all().filter(|download| matches(download));
        matching.map(|download| download.id).collect()
    }

    fn stop_request(&mut self, id: DownloadId, segment_index: usize) {
        if let Some(index) = self.index_of(id)
            && let Some(transfer) = &mut self.entries[index].transfer
        {
            let segment = &mut transfer.segments[segment_index];
            segment.pending_request = None;
            self.actions.extend(segment.request.take().map(Action::StopRequest));
        }
    }

    fn stop_all_requests(&mut self, id: DownloadId) {
        if let Some(index) = self.index_of(id)
            && let Some(transfer) = &self.entries[index].transfer
        {
            for segment_index in 0..transfer.segments.len() {
                self.stop_request(id, segment_index);
            }
        }
    }

    fn did_update(&mut self, id: DownloadId) {
        if let Some(download) = self.get(id)
            && !download.is_detached
        {
            let download = download.clone();
            self.actions.push_back(Action::Updated(download));
        }
    }
}

fn has_http_scheme(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

/// The offset of the last byte of a file.
fn last_offset(total_size: Option<u64>) -> u64 {
    total_size.and_then(|size| size.checked_sub(1)).unwrap_or(UNBOUNDED)
}

fn sample_rate(download: &mut Download, transfer: &mut Transfer, now: Instant) {
    let Some((sample_time, sample_size)) = transfer.rate_sample else {
        transfer.rate_sample = Some((now, download.downloaded_size));
        return;
    };
    let elapsed = now - sample_time;
    if elapsed < RATE_SAMPLE_INTERVAL {
        return;
    }
    let sample = download.downloaded_size.saturating_sub(sample_size) as f64 / elapsed.as_secs_f64();
    let rate = download.bytes_per_second.map_or(sample, |rate| {
        (1.0 - RATE_SAMPLE_WEIGHT) * rate as f64 + RATE_SAMPLE_WEIGHT * sample
    });
    download.bytes_per_second = Some(rate as u64);
    transfer.rate_sample = Some((now, download.downloaded_size));
}
