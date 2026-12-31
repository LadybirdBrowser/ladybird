/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use libhttp_rust::header::Header;
use libhttp_rust::header_list::HeaderList;

use super::*;

const MIB: u64 = 1024 * 1024;
const SIZE: u64 = 8 * MIB;
const SECOND: Duration = Duration::from_secs(1);

struct TestHost {
    options: Cell<DownloadOptions>,
    hsts: Cell<bool>,
    marked: RefCell<Vec<(PathBuf, bool)>>,
    undeletable_record: Cell<Option<i64>>,
    removed_records: RefCell<Vec<i64>>,
}

impl Host for Rc<TestHost> {
    fn options(&self) -> DownloadOptions {
        self.options.get()
    }

    fn should_upgrade_to_https(&self, _: DownloadId, url: &Url) -> bool {
        self.hsts.get() && url.scheme() == "http" && url.serialized_host() == Some("a.test")
    }

    fn move_file(&self, from: &Path, to: &Path, may_replace: bool) -> Result<()> {
        if !may_replace && to.exists() {
            return Err(std::io::ErrorKind::AlreadyExists.into());
        }
        std::fs::rename(from, to)
    }

    fn mark_as_downloaded(&self, path: &Path, is_private: bool) {
        self.marked.borrow_mut().push((path.to_owned(), is_private));
    }

    fn try_remove_record(&self, id: i64) -> bool {
        if self.undeletable_record.get() == Some(id) {
            return false;
        }
        self.removed_records.borrow_mut().push(id);
        true
    }
}

/// A browser whose requests, time and records a test controls. Its files are in a directory of its own.
struct Browser {
    downloads: Downloads,
    host: Rc<TestHost>,
    directory: PathBuf,
}

impl Drop for Browser {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.directory).ok();
    }
}

fn url(url: &str) -> Url {
    basic_parse(url, BasicParseOptions::new()).unwrap()
}

fn header_list(headers: &[(&str, &str)]) -> HeaderList {
    let mut list = HeaderList::new();
    for &(name, value) in headers {
        list.append(Header::new(name, value));
    }
    list
}

fn body(start: u64, size: u64) -> Vec<u8> {
    (start..start + size).map(|offset| (offset % 251) as u8).collect()
}

impl Browser {
    fn new() -> Self {
        static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let directory = std::env::temp_dir().join(format!("ladybird-downloads-{}-{count}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        let host = Rc::new(TestHost {
            options: Cell::new(DownloadOptions {
                maximum_connections: 4,
                splits_without_validators: false,
                restarts_stalled_connections: true,
            }),
            marked: RefCell::default(),
            hsts: Cell::new(false),
            undeletable_record: Cell::new(None),
            removed_records: RefCell::new(Vec::new()),
        });
        Self {
            downloads: Downloads::new(Box::new(host.clone())),
            host,
            directory,
        }
    }

    fn new_download(&self) -> NewDownload {
        NewDownload {
            url: url("http://a.test/file"),
            destination: self.directory.join("file.bin"),
            temporary_directory: None,
            is_private: false,
            private_session: None,
            total_size: None,
            may_replace_destination: false,
            can_issue_own_requests: true,
            can_restart_from_zero: true,
            response_policy: DownloadResponsePolicy::Default,
            retry_credentials: Some(DownloadCredentials::Include),
            failure: None,
        }
    }

    fn clear_regular_since(&mut self, since: UnixDateTime) -> bool {
        self.downloads
            .remove_inactive_created_since(since, DownloadHistoryScope::Regular)
    }

    fn actions(&mut self) -> Vec<Action> {
        std::iter::from_fn(|| {
            let action = self.downloads.next_action()?;
            if !matches!(&action, Action::RemoveRecord(id) if self.host.undeletable_record.get() == Some(*id)) {
                self.downloads.did_perform(&action);
            }
            Some(action)
        })
        .collect()
    }

    fn requests(&mut self) -> Vec<NewRequest> {
        let actions = self.actions().into_iter();
        actions
            .filter_map(|action| match action {
                Action::StartRequest(request) => Some(request),
                _ => None,
            })
            .collect()
    }

    fn request(&mut self) -> NewRequest {
        let mut requests = self.requests();
        assert_eq!(requests.len(), 1);
        requests.remove(0)
    }

    /// Adds the download and requests its file.
    fn start(&mut self, new: NewDownload) -> (DownloadId, NewRequest) {
        let id = self.downloads.add(new);
        self.downloads.request(id);
        (id, self.request())
    }

    fn respond(&mut self, request: &NewRequest, status: u32, headers: &[(&str, &str)]) {
        let headers = header_list(headers);
        self.downloads
            .did_receive_headers(request.download, request.request, &headers, Some(status), None, true);
    }

    fn respond_splittable(&mut self, request: &NewRequest) {
        let size = SIZE.to_string();
        let headers = [
            ("Content-Length", &*size),
            ("Accept-Ranges", "bytes"),
            ("ETag", "\"1\""),
        ];
        self.respond(request, 200, &headers);
    }

    fn respond_with_range(&mut self, request: &NewRequest) {
        let range = request.range.as_ref().unwrap().replace('=', " ");
        let headers = [("Content-Range", &*format!("{range}/{SIZE}")), ("ETag", "\"1\"")];
        self.respond(request, 206, &headers);
    }

    /// Starts a download that is split into four parts.
    fn start_split(&mut self) -> (DownloadId, Vec<NewRequest>) {
        let (id, first) = self.start(self.new_download());
        self.respond_splittable(&first);
        let mut requests = vec![first];
        requests.extend(self.requests());
        assert_eq!(requests.len(), 4);
        (id, requests)
    }

    fn receive(&mut self, request: &NewRequest, start: u64, size: u64) {
        let bytes = body(start, size);
        self.downloads
            .did_receive_data(request.download, Some(request.request), &bytes);
    }

    fn finish(&mut self, request: &NewRequest, delivered_size: u64, error: Option<&str>) {
        self.downloads
            .did_finish_request(request.download, request.request, delivered_size, error);
    }

    fn pass(&mut self, time: Duration) {
        self.downloads.now += time;
    }

    /// Wakes the downloads for everything that the actions say.
    fn wake(&mut self, actions: &[Action]) {
        for action in actions {
            if let Action::WakeAfter(wake, _) = action {
                self.downloads.did_wake(*wake);
            }
        }
    }

    fn get(&self, id: DownloadId) -> &Download {
        self.downloads.get(id).unwrap()
    }

    fn files(&self) -> Vec<String> {
        let entries = self.directory.read_dir().unwrap();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn assert_failed(&self, id: DownloadId, error: &str) {
        let download = self.get(id);
        assert_eq!(download.status, DownloadStatus::Failed);
        assert_eq!(download.error.as_deref(), Some(error));
        assert_eq!(self.files(), [""; 0]);
    }
}

#[test]
fn one_response_becomes_the_file() {
    let mut browser = Browser::new();
    let (id, request) = browser.start(browser.new_download());
    assert_eq!((&request.range, &request.if_range), (&None, &None));
    assert!(request.includes_credentials);
    assert_eq!(browser.files().len(), 1);
    assert_eq!(browser.host.marked.borrow().len(), 1);

    browser.respond(&request, 200, &[("Content-Length", "10")]);
    assert_eq!(browser.get(id).total_size, Some(10));
    assert!(matches!(
        browser.actions()[..],
        [Action::ResumeBody(_), Action::Updated(_)]
    ));
    browser.receive(&request, 0, 4);
    browser.receive(&request, 4, 6);
    browser.finish(&request, 10, None);

    let download = browser.get(id);
    assert_eq!(download.status, DownloadStatus::Completed);
    assert_eq!((download.downloaded_size, download.total_size), (10, Some(10)));
    assert_eq!(browser.files(), ["file.bin"]);
    assert_eq!(std::fs::read(browser.directory.join("file.bin")).unwrap(), body(0, 10));
    let actions = browser.actions();
    assert!(actions.iter().any(|action| matches!(
        action,
        Action::Ended {
            downloaded_size: 10,
            error: None,
            came_with_one_response: true,
            ..
        }
    )));
}

// A web test cannot create a symbolic link or inspect the partial file.
#[cfg(unix)]
#[test]
fn a_download_to_a_subdirectory_does_not_follow_links() {
    let mut browser = Browser::new();
    let mut new = browser.new_download();
    new.temporary_directory = Some(browser.directory.clone());
    new.destination = browser.directory.join("images/sub/file.bin");
    let (id, request) = browser.start(new);
    browser.respond(&request, 200, &[("Content-Length", "10")]);
    browser.receive(&request, 0, 10);
    assert_eq!(browser.files().len(), 1);
    assert!(!browser.directory.join("images").exists());

    std::fs::create_dir(browser.directory.join("images")).unwrap();
    std::os::unix::fs::symlink(&browser.directory, browser.directory.join("images/sub")).unwrap();
    browser.finish(&request, 10, None);
    assert_eq!(browser.get(id).status, DownloadStatus::Failed);
    assert_eq!(browser.files(), ["images"]);
}

#[test]
#[cfg(windows)]
fn a_move_to_another_volume_explains_the_folder_requirement() {
    use windows::Win32::Foundation::ERROR_NOT_SAME_DEVICE;

    let browser = Browser::new();
    let error = files::move_to_destination(
        &browser.directory.join("partial"),
        &browser.directory.join("images/file.bin"),
        |_, _| Err(std::io::Error::from_raw_os_error(ERROR_NOT_SAME_DEVICE.0 as i32)),
    )
    .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::CrossesDevices);
    assert!(error.to_string().contains("same filesystem"));
}

#[test]
fn a_file_that_appeared_is_only_replaced_if_the_user_chose_so() {
    for (may_replace, expected) in [(true, &["file.bin"][..]), (false, &["file (1).bin", "file.bin"])] {
        let mut browser = Browser::new();
        let mut new = browser.new_download();
        new.may_replace_destination = may_replace;
        let id = browser.downloads.add(new);
        std::fs::write(browser.directory.join("file.bin"), "other").unwrap();
        browser.downloads.did_receive_data(id, None, b"mine");
        browser.downloads.finish(id);
        assert_eq!(browser.files(), expected);
        assert_eq!(std::fs::read(&browser.get(id).destination).unwrap(), b"mine");
    }
}

#[test]
fn a_free_destination_is_not_that_of_another_download() {
    let mut browser = Browser::new();
    let free = |browser: &Browser| {
        let path = browser
            .downloads
            .free_destination(&browser.directory, Path::new("file.bin"));
        path.file_name().unwrap().to_str().unwrap().to_owned()
    };
    assert_eq!(free(&browser), "file.bin");
    let id = browser.downloads.add(browser.new_download());
    assert_eq!(free(&browser), "file (1).bin");
    std::fs::write(browser.directory.join("file (1).bin"), "").unwrap();
    assert_eq!(free(&browser), "file (2).bin");
    browser.downloads.cancel(id);
    assert_eq!(free(&browser), "file.bin");
}

#[test]
fn errors_fail_the_download_and_leave_no_file() {
    let mut browser = Browser::new();
    let (id, request) = browser.start(browser.new_download());
    browser.respond(&request, 404, &[]);
    browser.assert_failed(id, "Received error response code 404 while downloading file");

    let (id, request) = browser.start(browser.new_download());
    browser.receive(&request, 0, 5);
    browser.finish(&request, 5, Some("Connection lost"));
    browser.assert_failed(id, "Unable to download file: Connection lost");

    let mut new = browser.new_download();
    new.failure = Some("No".to_owned());
    let id = browser.downloads.add(new);
    browser.assert_failed(id, "No");

    let mut new = browser.new_download();
    new.destination = browser.directory.join("missing/file.bin");
    let id = browser.downloads.add(new);
    assert!(
        browser
            .get(id)
            .error
            .as_ref()
            .unwrap()
            .starts_with("Unable to save downloaded file: ")
    );
}

#[test]
fn hsts_precedes_the_credentials_check_on_each_redirect() {
    let mut browser = Browser::new();
    browser.host.hsts.set(true);
    let mut new = browser.new_download();
    new.url = url("https://a.test/file");
    new.retry_credentials = Some(DownloadCredentials::SameOrigin);
    let (_, first) = browser.start(new);
    browser.respond(&first, 302, &[("Location", "http://a.test/other")]);
    let next = browser.request();
    assert_eq!(next.url.as_str(), "https://a.test/other");
    assert!(next.includes_credentials);
    browser.respond(&next, 302, &[("Location", "http://b.test/file")]);
    let away = browser.request();
    assert!(!away.includes_credentials);
    browser.respond(&away, 302, &[("Location", "http://a.test/final")]);
    let last = browser.request();
    assert_eq!(last.url.as_str(), "https://a.test/final");
    assert!(!last.includes_credentials);
}

#[test]
fn hsts_changes_the_origin_of_the_first_request_and_of_a_retry() {
    let mut browser = Browser::new();
    browser.host.hsts.set(true);
    let mut new = browser.new_download();
    new.retry_credentials = Some(DownloadCredentials::SameOrigin);
    let (id, first) = browser.start(new);
    assert_eq!(first.url.as_str(), "https://a.test/file");
    assert!(!first.includes_credentials);
    browser.downloads.cancel(id);
    let actions = browser.actions();
    browser.wake(&actions);
    browser.downloads.retry(id, false);
    let retry = browser.request();
    assert_eq!(retry.url.as_str(), "https://a.test/file");
    assert!(!retry.includes_credentials);
}

#[test]
fn hsts_upgraded_downloads_resume_with_https_ranges() {
    let mut browser = Browser::new();
    browser.downloads.restore(Vec::new(), 0);
    browser.host.hsts.set(true);
    let (id, first) = browser.start(browser.new_download());
    browser.respond(&first, 302, &[("Location", "/other")]);
    let next = browser.request();
    assert_eq!(next.url.as_str(), "https://a.test/other");
    browser.respond_splittable(&next);
    browser.receive(&next, 0, 10);
    browser.downloads.pause(id);
    let record = last_record(browser.actions()).unwrap();
    assert_eq!(record.display_url, "http://a.test/file");
    assert_eq!(record.url, "https://a.test/other");

    browser.host.hsts.set(false);
    browser.downloads.resume(id);
    let requests = browser.requests();
    assert_eq!(requests.len(), 4);
    assert!(requests[0].range.as_ref().unwrap().starts_with("bytes=10-"));
    for request in requests {
        assert!(request.range.is_some());
        assert_eq!(request.if_range.as_deref(), Some("\"1\""));
        assert_eq!(request.url.as_str(), "https://a.test/other");
    }
}

#[test]
fn hsts_discards_partial_http_files_on_resume() {
    for connections in [1, 4] {
        for restore in [false, true] {
            let mut browser = Browser::new();
            browser.downloads.restore(Vec::new(), 0);
            browser.host.options.set(DownloadOptions {
                maximum_connections: connections,
                ..browser.host.options.get()
            });
            let (id, first) = browser.start(browser.new_download());
            browser.respond_splittable(&first);
            browser.receive(&first, 0, MIB + 1);
            let ranges = browser.requests();
            assert_eq!(ranges.len(), connections as usize - 1);
            if let Some(range) = ranges.last() {
                browser.respond_with_range(range);
                browser.receive(range, 6 * MIB, 64);
            }
            browser.downloads.pause(id);
            let record = last_record(browser.actions()).unwrap();
            assert_eq!(record.url, "http://a.test/file");
            let partial = record.temporary_path.clone();
            if restore {
                browser.downloads = Downloads::new(Box::new(browser.host.clone()));
                browser.downloads.restore(vec![record], 0);
            }

            browser.host.hsts.set(true);
            browser.downloads.resume(id);
            let whole = browser.request();
            assert_eq!((&whole.range, &whole.if_range), (&None, &None));
            assert_eq!(whole.url.as_str(), "https://a.test/file");
            assert_eq!(browser.get(id).downloaded_size, 0);
            assert_eq!(std::fs::metadata(partial).unwrap().len(), 0);
            browser.respond(&whole, 200, &[("Content-Length", "3")]);
            browser.receive(&whole, 100, 3);
            browser.finish(&whole, 3, None);
            assert_eq!(std::fs::read(&browser.get(id).destination).unwrap(), body(100, 3));
        }
    }
}

#[test]
fn hsts_restarts_the_whole_download_on_a_segment_retry() {
    let mut browser = Browser::new();
    let (id, requests) = browser.start_split();
    browser.receive(&requests[0], 0, 32);
    browser.host.hsts.set(true);
    browser.finish(&requests[1], 0, Some("Disconnected"));
    let whole = browser.request();
    assert!(whole.range.is_none() && whole.if_range.is_none());
    assert_eq!(whole.url.as_str(), "https://a.test/file");
    browser.receive(&requests[0], 32, 32);
    assert_eq!(browser.get(id).downloaded_size, 0);
    assert!(browser.downloads.segments(id).is_empty());
}

#[test]
fn hsts_only_replaces_an_adopted_response_if_it_can_be_requested_again() {
    for credentials in [Some(DownloadCredentials::Include), None] {
        let mut browser = Browser::new();
        let mut new = browser.new_download();
        new.can_restart_from_zero = false;
        new.retry_credentials = credentials;
        let id = browser.downloads.add(new);
        let request = browser.downloads.adopt_response(id).unwrap();
        let headers = header_list(&[("Content-Length", "100"), ("Accept-Ranges", "bytes"), ("ETag", "\"1\"")]);
        browser
            .downloads
            .did_receive_headers(id, request, &headers, Some(200), None, true);
        browser.downloads.did_receive_data(id, Some(request), b"partial");
        browser.downloads.pause(id);
        browser.host.hsts.set(true);
        browser.downloads.resume(id);
        if credentials.is_some() {
            let whole = browser.request();
            assert_eq!(whole.url.as_str(), "https://a.test/file");
            assert!(whole.range.is_none() && whole.if_range.is_none());
        } else {
            assert!(browser.requests().is_empty());
            assert_eq!(browser.get(id).status, DownloadStatus::Failed);
        }
    }
}

#[test]
fn hsts_takes_effect_before_splitting_an_http_response() {
    let mut browser = Browser::new();
    let (id, first) = browser.start(browser.new_download());
    browser.host.hsts.set(true);
    browser.respond_splittable(&first);
    let whole = browser.request();
    assert_eq!(whole.url.as_str(), "https://a.test/file");
    assert!(whole.range.is_none() && whole.if_range.is_none());
    assert!(!browser.get(id).can_resume);
}

#[test]
fn redirects_are_followed_with_care() {
    let mut browser = Browser::new();
    let mut new = browser.new_download();
    new.retry_credentials = Some(DownloadCredentials::SameOrigin);
    let id = browser.downloads.add(new);
    browser.downloads.cancel(id);
    let actions = browser.actions();
    browser.wake(&actions);
    browser.downloads.retry(id, false);

    let request = browser.request();
    browser.respond(&request, 302, &[("Location", "/other")]);
    let request = browser.request();
    assert_eq!(request.url.as_str(), "http://a.test/other");
    assert!(request.includes_credentials);
    browser.respond(&request, 302, &[("Location", "https://b.test/")]);
    let request = browser.request();
    assert_eq!(request.url.as_str(), "https://b.test/");
    assert!(!request.includes_credentials);
    assert_eq!(browser.get(id).url.as_str(), "http://a.test/file");
    browser.respond(&request, 302, &[("Location", "file:///etc/passwd")]);
    browser.assert_failed(id, "Received an invalid redirect location while downloading file");

    let (id, request) = browser.start(browser.new_download());
    browser.respond(&request, 302, &[]);
    browser.assert_failed(
        id,
        "Received a redirect response without a location while downloading file",
    );

    let (id, mut request) = browser.start(browser.new_download());
    for _ in 0..MAXIMUM_REDIRECTS {
        browser.respond(&request, 307, &[("Location", "/file")]);
        request = browser.request();
    }
    browser.respond(&request, 307, &[("Location", "/file")]);
    browser.assert_failed(id, "Received too many redirects while downloading file");
}

#[test]
fn parts_make_up_the_file() {
    let mut browser = Browser::new();
    let (id, requests) = browser.start_split();
    assert_eq!(requests[1].range.as_deref(), Some("bytes=2097152-4194303"));
    assert_eq!(requests[1].if_range.as_deref(), Some("\"1\""));
    assert_eq!(browser.downloads.segments(id).len(), 4);
    assert!(browser.get(id).can_resume);

    for (index, request) in requests.iter().enumerate().rev() {
        if index > 0 {
            browser.respond_with_range(request);
        }
        // NB: What comes after the end of the part is dropped.
        browser.receive(request, index as u64 * 2 * MIB, 2 * MIB + 5);
    }
    assert_eq!(browser.get(id).status, DownloadStatus::Completed);
    assert_eq!(browser.get(id).downloaded_size, SIZE);
    assert!(std::fs::read(browser.directory.join("file.bin")).unwrap() == body(0, SIZE));
}

#[test]
fn an_idle_connection_takes_over_half_of_the_rest() {
    let mut browser = Browser::new();
    browser.host.options.set(DownloadOptions {
        maximum_connections: 2,
        ..browser.host.options.get()
    });
    let (id, first) = browser.start(browser.new_download());
    browser.respond_splittable(&first);
    let second = browser.request();
    browser.receive(&first, 0, 4 * MIB);
    assert!(
        browser.requests().is_empty(),
        "the second part is not known to be right yet"
    );
    browser.respond_with_range(&second);
    assert_eq!(browser.request().range.as_deref(), Some("bytes=6291456-8388607"));
    assert_eq!(browser.downloads.segments(id)[1], (4 * MIB, 6 * MIB - 1, 4 * MIB));
}

#[test]
fn parts_are_given_up_if_the_server_does_not_serve_them() {
    for (status, headers) in [
        (403, vec![]),
        (200, vec![]),
        (206, vec![("Content-Range", "bytes 0-5/8388608")]),
        (
            206,
            vec![("Content-Range", "bytes 2097152-4194303/8388608"), ("ETag", "\"2\"")],
        ),
    ] {
        let mut browser = Browser::new();
        let (id, requests) = browser.start_split();
        browser.respond(&requests[1], status, &headers);
        let stopped = browser.actions().into_iter();
        let stopped = stopped.filter(|action| matches!(action, Action::StopRequest(_)));
        assert_eq!(stopped.count(), 3);
        assert!(!browser.get(id).can_resume);

        browser.receive(&requests[0], 0, SIZE);
        assert_eq!(browser.get(id).status, DownloadStatus::Completed);
    }
}

#[test]
fn a_changed_file_is_downloaded_from_the_start_once() {
    let mut browser = Browser::new();
    let (id, requests) = browser.start_split();
    browser.receive(&requests[0], 0, MIB);
    browser.respond(&requests[1], 416, &[]);
    assert_eq!(browser.get(id).downloaded_size, 0);
    let first = browser.request();
    assert_eq!(first.range, None);
    // NB: The first response does not matter anymore.
    browser.receive(&requests[0], MIB, MIB);
    assert_eq!(browser.get(id).downloaded_size, 0);

    browser.respond_splittable(&first);
    let requests = browser.requests();
    browser.respond(&requests[0], 416, &[]);
    browser.assert_failed(id, "The file on the server changed while it was being downloaded");
}

#[test]
fn a_server_that_refuses_gets_time() {
    let mut browser = Browser::new();
    let (id, mut request) = browser.start(browser.new_download());
    for (retry_after, seconds) in [
        (Some("7"), 7),
        (Some("4294967295"), 60),
        (Some("soon"), 4),
        (None, 8),
        (None, 16),
    ] {
        let headers: Vec<_> = retry_after.map(|value| ("Retry-After", value)).into_iter().collect();
        browser.respond(&request, 429, &headers);
        assert!(browser.get(id).is_waiting_to_retry);
        let actions = browser.actions();
        assert!(
            actions
                .iter()
                .any(|action| matches!(action, Action::WakeAfter(_, delay) if delay.as_secs() == seconds))
        );
        browser.wake(&actions);
        request = browser.request();
    }
    browser.respond(&request, 503, &[]);
    browser.assert_failed(id, "The server is refusing further requests for this file");
}

#[test]
fn a_stalled_part_is_requested_again_until_the_download_pauses() {
    let mut browser = Browser::new();
    let (id, first) = browser.start(browser.new_download());
    browser.respond_splittable(&first);
    let mut check = browser.actions();
    let mut delays = Vec::new();
    for _ in 0..40 {
        if browser.get(id).status != DownloadStatus::InProgress {
            break;
        }
        browser.pass(STALL_TIMEOUT);
        browser.wake(&check);
        check = browser.actions();
        delays.extend(check.iter().filter_map(|action| match action {
            Action::WakeAfter(_, delay) if *delay != STALL_CHECK_INTERVAL => Some(delay.as_secs()),
            _ => None,
        }));
    }
    delays.dedup();
    assert_eq!(delays, [2, 4]);
    let download = browser.get(id);
    assert_eq!(download.status, DownloadStatus::Paused);
    assert_eq!(
        download.error.as_deref(),
        Some("The download stalled and could not be revived")
    );
}

#[test]
fn a_paused_download_goes_on_where_it_was() {
    let mut browser = Browser::new();
    let (id, requests) = browser.start_split();
    browser.receive(&requests[0], 0, MIB);
    browser.downloads.pause(id);
    assert_eq!(browser.get(id).status, DownloadStatus::Paused);
    browser.receive(&requests[0], MIB, MIB);
    assert_eq!(browser.get(id).downloaded_size, MIB);
    browser.actions();

    browser.downloads.resume(id);
    let requests = browser.requests();
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[0].range.as_deref(), Some("bytes=1048576-2097151"));
    browser.respond_with_range(&requests[0]);
    browser.receive(&requests[0], MIB, MIB);
    assert_eq!(browser.get(id).downloaded_size, 2 * MIB);

    // Without its partial file, the download starts over.
    browser.downloads.pause(id);
    std::fs::remove_file(browser.directory.join(&browser.files()[0])).unwrap();
    browser.actions();
    browser.downloads.resume(id);
    assert_eq!(browser.request().range, None);
}

#[test]
fn resuming_reports_a_file_error_before_starting_any_requests() {
    let mut browser = Browser::new();
    let (id, _) = browser.start_split();
    browser.downloads.pause(id);
    let path = browser.directory.join(&browser.files()[0]);
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    browser.actions();
    browser.downloads.resume(id);
    assert_eq!(browser.get(id).status, DownloadStatus::Failed);
    assert!(browser.get(id).failed_to_save);
    assert!(browser.requests().is_empty());
}

#[test]
fn a_canceled_download_can_be_tried_again() {
    let mut browser = Browser::new();
    let (id, first) = browser.start(browser.new_download());
    browser.receive(&first, 0, 5);
    browser.downloads.cancel(id);
    assert_eq!(browser.files(), [""; 0]);
    let actions = browser.actions();
    let error = actions.iter().find_map(|action| match action {
        Action::Ended { error, .. } => error.as_deref(),
        _ => None,
    });
    assert_eq!(error, Some("Download was canceled"));

    browser.downloads.retry(id, false);
    assert_eq!(
        browser.get(id).status,
        DownloadStatus::Canceled,
        "the attempt is still there"
    );
    browser.wake(&actions);
    browser.downloads.retry(id, false);
    let request = browser.request();
    browser.receive(&first, 0, 5);
    assert_eq!(browser.get(id).downloaded_size, 0);
    browser.receive(&request, 0, 3);
    browser.finish(&request, 3, None);
    assert_eq!(browser.get(id).status, DownloadStatus::Completed);

    browser.actions();
    browser.downloads.retry(id, false);
    assert_eq!(browser.get(id).status, DownloadStatus::Completed);

    let mut new = browser.new_download();
    new.url = url("blob:http://a.test/x");
    let id = browser.downloads.add(new);
    browser.downloads.cancel(id);
    assert!(!browser.get(id).can_retry);
}

#[test]
fn updates_are_limited_and_have_a_rate() {
    let mut browser = Browser::new();
    let (id, request) = browser.start(browser.new_download());
    let updates = |browser: &mut Browser| {
        let actions = browser.actions();
        let updates = actions.iter().filter(|action| matches!(action, Action::Updated(_)));
        updates.count()
    };
    browser.receive(&request, 0, 1000);
    assert_eq!(updates(&mut browser), 1);
    browser.receive(&request, 1000, 1000);
    assert_eq!(updates(&mut browser), 0);
    browser.pass(SECOND);
    browser.receive(&request, 2000, 1000);
    assert_eq!(updates(&mut browser), 1);
    assert_eq!(browser.get(id).bytes_per_second, Some(2000));
    browser.pass(SECOND);
    browser.receive(&request, 3000, 1000);
    assert_eq!(browser.get(id).bytes_per_second, Some(1700));
}

#[test]
fn private_downloads_outlive_their_windows_unseen() {
    let mut browser = Browser::new();
    let session = |id, has_ended| Some(Session { id, has_ended });
    let mut start = |session| {
        let new = NewDownload {
            is_private: true,
            private_session: session,
            ..browser.new_download()
        };
        browser.start(new)
    };
    let (ongoing, request) = start(session(1, false));
    let (canceled, _) = start(session(1, false));
    let (other, _) = start(session(2, false));
    browser.downloads.cancel(canceled);
    browser.actions();

    browser.downloads.discard_private(session(1, true));
    let actions = browser.actions();
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, Action::DetachedDownloadsChanged))
    );
    assert!(browser.downloads.has_detached());
    assert!(browser.downloads.get(canceled).is_none());
    assert_eq!(browser.get(other).status, DownloadStatus::InProgress);

    browser.receive(&request, 0, 5);
    browser.finish(&request, 5, None);
    assert_eq!(browser.files().len(), 2);
    assert!(!browser.downloads.has_detached());
    let actions = browser.actions();
    let is_seen = |action: &Action| matches!(action, Action::Updated(_) | Action::Removed { .. });
    assert!(!actions.iter().any(is_seen));
    browser.wake(&actions);
    assert!(browser.downloads.get(ongoing).is_none());
    assert!(!browser.actions().iter().any(is_seen));

    browser.downloads.discard_private(None);
    assert_eq!(browser.downloads.all().count(), 0);
    assert_eq!(browser.files(), ["file.bin"]);
}

#[test]
fn inactive_downloads_of_a_time_can_be_removed() {
    let mut browser = Browser::new();
    let active = browser.downloads.add(browser.new_download());
    let canceled = browser.downloads.add(browser.new_download());
    browser.downloads.cancel(canceled);
    let created = browser.get(canceled).created_time;
    let later = UnixDateTime::from_nanoseconds_since_epoch(created.nanoseconds_since_epoch() + 1);
    browser
        .downloads
        .remove_inactive_created_since(later, DownloadHistoryScope::All);
    browser
        .downloads
        .remove_inactive_created_since(UnixDateTime::epoch(), DownloadHistoryScope::Private);
    assert_eq!(browser.downloads.all().count(), 2);
    browser
        .downloads
        .remove_inactive_created_since(UnixDateTime::epoch(), DownloadHistoryScope::Regular);
    assert_eq!(
        browser.downloads.all().map(|download| download.id).collect::<Vec<_>>(),
        [active]
    );
}

#[test]
fn clearing_download_history_includes_only_the_selected_private_session() {
    let mut browser = Browser::new();
    let mut add = |is_private: bool, session: Option<u64>| {
        let new = NewDownload {
            is_private,
            private_session: session.map(|id| Session { id, has_ended: false }),
            ..browser.new_download()
        };
        let id = browser.downloads.add(new);
        browser.downloads.cancel(id);
        id
    };
    let normal = add(false, None);
    let closing = add(true, Some(1));
    let current = add(true, Some(2));
    let unassigned = add(true, None);

    let since = UnixDateTime::epoch();
    assert!(
        browser
            .downloads
            .remove_inactive_created_since(since, DownloadHistoryScope::RegularAndPrivateSession { id: 2 })
    );
    assert!(browser.downloads.get(normal).is_none());
    assert!(browser.downloads.get(current).is_none());
    assert!(browser.downloads.get(closing).is_some());
    assert!(browser.downloads.get(unassigned).is_some());

    // Settings can clear every session, including ones still closing after a reset.
    assert!(
        browser
            .downloads
            .remove_inactive_created_since(since, DownloadHistoryScope::All)
    );
    assert_eq!(browser.downloads.all().count(), 0);
}

#[test]
fn clearing_download_history_retries_failed_deletions() {
    let mut browser = Browser::new();
    browser.downloads.restore(Vec::new(), 0);
    let active = browser.downloads.add(browser.new_download());
    let other = browser.downloads.add(browser.new_download());
    let retained = browser.downloads.add(browser.new_download());
    browser.downloads.cancel(other);
    browser.downloads.cancel(retained);
    browser.actions();

    browser
        .host
        .undeletable_record
        .set(Some(retained.0.try_into().unwrap()));
    let since = UnixDateTime::epoch();
    assert!(
        !browser
            .downloads
            .remove_inactive_created_since(since, DownloadHistoryScope::All)
    );
    assert!(matches!(
        browser.actions().as_slice(),
        [Action::Removed { download, .. }, Action::Forgotten(id)] if *download == other && *id == other
    ));
    assert!(browser.downloads.get(other).is_none());
    assert!(browser.downloads.get(retained).is_some());
    assert!(
        !browser
            .downloads
            .remove_inactive_created_since(since, DownloadHistoryScope::All)
    );
    assert!(browser.actions().is_empty());

    browser.host.undeletable_record.set(None);
    assert!(
        browser
            .downloads
            .remove_inactive_created_since(since, DownloadHistoryScope::All)
    );
    assert!(matches!(
        browser.actions().as_slice(),
        [Action::Removed { download, .. }, Action::Forgotten(id)] if *download == retained && *id == retained
    ));
    assert!(browser.downloads.get(retained).is_none());
    assert_eq!(browser.get(active).status, DownloadStatus::InProgress);
}

#[test]
fn clearing_download_history_retries_a_record_already_missing_from_the_list() {
    let mut browser = Browser::new();
    browser.downloads.restore(Vec::new(), 0);
    let id = browser.downloads.add(browser.new_download());
    browser.downloads.cancel(id);
    browser.actions();
    let record_id = id.0.try_into().unwrap();
    browser.host.undeletable_record.set(Some(record_id));
    browser.downloads.remove_inactive(id);
    assert!(browser.downloads.get(id).is_none());
    browser.actions();

    let since = UnixDateTime::epoch();
    assert!(
        !browser
            .downloads
            .remove_inactive_created_since(since, DownloadHistoryScope::Regular)
    );
    browser.host.undeletable_record.set(None);
    assert!(
        browser
            .downloads
            .remove_inactive_created_since(since, DownloadHistoryScope::All)
    );
    assert_eq!(*browser.host.removed_records.borrow(), [record_id]);
    assert!(browser.actions().is_empty());
}

#[test]
fn clearing_download_history_retries_a_failed_deletion_from_startup() {
    let mut browser = Browser::new();
    browser.downloads.restore(Vec::new(), 0);
    let (_, first) = browser.start(browser.new_download());
    browser.respond_splittable(&first);
    browser.receive(&first, 0, MIB);
    browser.downloads.pause_all();
    let record = last_record(browser.actions()).unwrap();
    std::fs::remove_file(&record.temporary_path).unwrap();

    let id = record.id;
    let since = record.created_time;
    let later = UnixDateTime::from_nanoseconds_since_epoch(since.nanoseconds_since_epoch() + 1);
    browser.host.undeletable_record.set(Some(id));
    let mut downloads = Downloads::new(Box::new(browser.host.clone()));
    downloads.restore(vec![record], id.try_into().unwrap());
    assert_eq!(downloads.all().count(), 0);

    assert!(downloads.remove_inactive_created_since(later, DownloadHistoryScope::All));
    assert!(downloads.remove_inactive_created_since(since, DownloadHistoryScope::Private));
    assert!(!downloads.remove_inactive_created_since(since, DownloadHistoryScope::Regular));
    assert!(!downloads.remove_inactive_created_since(since, DownloadHistoryScope::All));
    browser.host.undeletable_record.set(None);
    assert!(downloads.remove_inactive_created_since(since, DownloadHistoryScope::RegularAndPrivateSession { id: 1 }));

    assert_eq!(*browser.host.removed_records.borrow(), [id]);

    // A successful retry leaves nothing to delete or announce.
    browser.host.undeletable_record.set(Some(id));
    assert!(downloads.remove_inactive_created_since(since, DownloadHistoryScope::All));
    assert!(downloads.next_action().is_none());
}

fn download_retried_after_clock_rollback() -> (Browser, DownloadId, UnixDateTime) {
    let mut browser = Browser::new();
    browser.downloads.restore(Vec::new(), 0);
    let (id, first) = browser.start(browser.new_download());
    browser.respond_splittable(&first);
    browser.receive(&first, 0, MIB);
    browser.downloads.pause_all();
    let mut record = last_record(browser.actions()).unwrap();
    let since = UnixDateTime::from_milliseconds_since_epoch(record.created_time.milliseconds_since_epoch() + 3_600_000);
    record.created_time = since;

    let record_id = record.id;
    browser.host.undeletable_record.set(Some(record_id));
    browser.downloads = Downloads::new(Box::new(browser.host.clone()));
    browser.downloads.restore(vec![record], id.0);
    browser.downloads.cancel(id);
    let actions = browser.actions();
    browser.wake(&actions);
    assert!(!browser.clear_regular_since(since));

    browser.downloads.retry(id, false);
    assert!(browser.get(id).created_time < since);
    assert!(browser.clear_regular_since(since));
    (browser, id, since)
}

#[test]
fn retrying_a_download_with_an_earlier_clock_does_not_hide_its_saved_record() {
    let (mut browser, id, since) = download_retried_after_clock_rollback();
    let record_id = i64::try_from(id.0).unwrap();
    // Cancel the next attempt before it can save a replacement record.
    browser.downloads.cancel(id);
    browser.actions();
    assert!(
        browser
            .downloads
            .remove_inactive_created_since(since, DownloadHistoryScope::Private)
    );
    assert!(!browser.clear_regular_since(since));

    browser.host.undeletable_record.set(None);
    assert!(browser.clear_regular_since(since));
    assert_eq!(*browser.host.removed_records.borrow(), [record_id]);
    // The current attempt is outside the time range and stays in the list.
    assert_eq!(browser.get(id).status, DownloadStatus::Canceled);
    assert!(browser.actions().is_empty());
    assert!(browser.clear_regular_since(since));
    assert_eq!(*browser.host.removed_records.borrow(), [record_id]);
}

#[test]
fn a_new_resumable_attempt_uses_its_own_creation_time_for_removal() {
    let (mut browser, id, since) = download_retried_after_clock_rollback();
    let request = browser.request();
    browser.respond_splittable(&request);
    browser.receive(&request, 0, MIB);
    browser.downloads.pause_all();
    let saved = last_record(browser.actions()).unwrap();
    assert!(saved.created_time < since);

    browser.downloads.cancel(id);
    browser.actions();
    assert!(browser.clear_regular_since(since));
    assert!(!browser.clear_regular_since(saved.created_time));
    browser.host.undeletable_record.set(None);
    assert!(browser.clear_regular_since(saved.created_time));
    assert!(browser.downloads.get(id).is_none());
}

#[test]
fn forgetting_a_retried_download_keeps_the_time_of_the_failed_removal() {
    let (mut browser, id, since) = download_retried_after_clock_rollback();
    browser.downloads.cancel(id);
    browser.actions();
    browser.downloads.remove_inactive(id);
    assert!(browser.downloads.get(id).is_none());
    assert!(!browser.clear_regular_since(since));
    browser.host.undeletable_record.set(None);
    assert!(browser.clear_regular_since(since));
    assert_eq!(*browser.host.removed_records.borrow(), [i64::try_from(id.0).unwrap()]);
}

fn last_record(actions: Vec<Action>) -> Option<Record> {
    let records = actions.into_iter().filter_map(|action| match action {
        Action::SaveRecord(record) => Some(record),
        _ => None,
    });
    records.last()
}

#[test]
fn a_download_goes_on_in_the_next_run() {
    let mut browser = Browser::new();
    browser.downloads.restore(Vec::new(), 41);
    let (id, first) = browser.start(browser.new_download());
    assert_eq!(id, DownloadId(42));
    browser.respond_splittable(&first);
    browser.receive(&first, 0, 3 * MIB / 2);
    browser.downloads.pause_all();
    let record = last_record(browser.actions()).unwrap();
    assert_eq!(
        (record.id, record.total_size, &*record.etag),
        (42, SIZE as i64, "\"1\"")
    );

    let next_run = || Downloads::new(Box::new(browser.host.clone()));

    // A record that cannot be read is left alone, with its file.
    let mut downloads = next_run();
    let unknown = Record {
        segments: "[]".to_owned(),
        ..record.clone()
    };
    downloads.restore(vec![unknown], 42);
    assert_eq!(downloads.all().count(), 0);
    assert!(browser.host.removed_records.borrow().is_empty());
    assert_eq!(browser.files().len(), 1);

    let mut downloads = next_run();
    downloads.restore(vec![record.clone()], 42);
    let download = downloads.get(id).unwrap();
    assert_eq!(download.status, DownloadStatus::Paused);
    assert_eq!(download.downloaded_size, 3 * MIB / 2);
    downloads.resume(id);
    // The end of what was written may be lost.
    assert_eq!(downloads.segments(id)[0], (0, 2 * MIB - 1, MIB / 2));

    // A record that cannot be right is removed, with its file.
    let mut downloads = next_run();
    let wrong = Record {
        total_size: 5,
        ..record
    };
    downloads.restore(vec![wrong], 42);
    assert_eq!(downloads.all().count(), 0);
    assert_eq!(*browser.host.removed_records.borrow(), [42]);
    assert_eq!(browser.files(), [""; 0]);
}

#[test]
fn restored_downloads_keep_their_saved_paths() {
    let mut browser = Browser::new();
    browser.downloads.restore(Vec::new(), 0);
    let (id, first) = browser.start(browser.new_download());
    browser.respond_splittable(&first);
    browser.receive(&first, 0, 3 * MIB / 2);
    browser.downloads.pause_all();
    let mut record = last_record(browser.actions()).unwrap();

    let destination = browser.directory.join(".saved.bin");
    let partial = browser
        .directory
        .join(".saved.bin.1.11111111-2222-4333-8444-555555555555.download");
    std::fs::rename(&record.temporary_path, &partial).unwrap();
    record.temporary_path = partial.clone();
    record.destination = destination.clone();

    browser.downloads = Downloads::new(Box::new(browser.host.clone()));
    browser.downloads.restore(vec![record], id.0);
    browser.downloads.resume(id);
    assert_eq!(browser.get(id).downloaded_size, MIB / 2);
    assert_eq!(browser.host.marked.borrow().last().unwrap().0, partial);
    browser.downloads.cancel(id);
    let actions = browser.actions();
    browser.wake(&actions);
    assert!(!partial.exists());

    browser.downloads.retry(id, false);
    let request = browser.request();
    browser.receive(&request, 0, 3);
    browser.finish(&request, 3, None);
    assert_eq!(browser.get(id).status, DownloadStatus::Completed);
    assert_eq!(browser.get(id).destination, destination);
    browser.downloads.remove_inactive(id);
    assert!(browser.downloads.get(id).is_none());
    assert_eq!(std::fs::read(destination).unwrap(), body(0, 3));
}

#[test]
fn restored_extension_downloads_keep_their_response_policy() {
    for (policy, status) in [
        (DownloadResponsePolicy::RequireContent, 204),
        (DownloadResponsePolicy::AllowErrors, 404),
    ] {
        let mut browser = Browser::new();
        browser.downloads.restore(Vec::new(), 0);
        let mut new = browser.new_download();
        new.response_policy = policy;
        new.destination = browser.directory.join("sub/file.bin");
        new.temporary_directory = Some(browser.directory.clone());
        let (id, first) = browser.start(new);
        browser.respond_splittable(&first);
        browser.receive(&first, 0, MIB);
        browser.downloads.pause_all();
        let record = last_record(browser.actions()).unwrap();

        browser.downloads = Downloads::new(Box::new(browser.host.clone()));
        browser.downloads.restore(vec![record.clone()], id.0);
        browser.downloads.resume(id);
        let ranged = browser.requests().remove(0);
        assert!(ranged.range.is_some());
        // The server no longer serves ranges. Apply the original policy to the new whole response.
        browser.respond(&ranged, 416, &[]);
        let whole = browser.request();
        assert!(whole.range.is_none());
        browser.respond(&whole, status, &[("Content-Length", "1")]);
        if policy == DownloadResponsePolicy::RequireContent {
            assert_eq!(browser.get(id).status, DownloadStatus::Failed);
            assert_eq!(browser.get(id).http_error_status, Some(204));
        } else {
            browser.receive(&whole, 0, 1);
            browser.finish(&whole, 1, None);
            assert_eq!(browser.get(id).status, DownloadStatus::Completed);
            assert_eq!(std::fs::read(&record.destination).unwrap(), [0]);
        }
        // Older versions only restore plain arrays of segments.
        assert!(serde_json::from_str::<Vec<serde_json::Value>>(&record.segments).is_err());
        // They also only recognize orphaned partial files with a 36-character UUID.
        let name = record.temporary_path.file_name().unwrap().to_str().unwrap();
        assert_eq!(name.rsplit('.').nth(1).unwrap().len(), 32);
    }
}

#[test]
fn every_request_has_the_credentials_of_the_download() {
    for (credentials, includes_credentials) in [
        (DownloadCredentials::Omit, false),
        (DownloadCredentials::SameOrigin, true),
        (DownloadCredentials::Include, true),
    ] {
        let mut browser = Browser::new();
        browser.downloads.restore(Vec::new(), 0);
        let mut new = browser.new_download();
        new.retry_credentials = Some(credentials);
        let (id, first) = browser.start(new);
        assert_eq!(first.includes_credentials, includes_credentials);
        browser.respond_splittable(&first);
        let actions = browser.actions();
        let mut requests = actions.iter().filter_map(|action| match action {
            Action::StartRequest(request) => Some(request),
            _ => None,
        });
        assert_eq!(requests.next().unwrap().includes_credentials, includes_credentials);
        let record = last_record(actions).unwrap();
        // Older versions always include credentials, so they must not find a download that leaves some out.
        let is_for_older_versions = credentials == DownloadCredentials::Include;
        let segments = serde_json::from_str::<Vec<serde_json::Value>>(&record.segments);
        assert_eq!(segments.is_ok(), is_for_older_versions);
        let name = record.temporary_path.file_name().unwrap().to_str().unwrap();
        assert_eq!(name.rsplit('.').nth(1).unwrap().len() == 36, is_for_older_versions);

        let mut downloads = Downloads::new(Box::new(browser.host.clone()));
        downloads.restore(vec![record], 0);
        downloads.resume(id);
        let requests = std::iter::from_fn(|| downloads.next_action()).filter_map(|action| match action {
            Action::StartRequest(request) => Some(request.includes_credentials),
            _ => None,
        });
        let requests: Vec<_> = requests.collect();
        assert!(!requests.is_empty() && requests.iter().all(|&includes| includes == includes_credentials));
    }
}

#[test]
fn restored_download_is_retried_with_the_credentials_of_the_first_request() {
    let mut browser = Browser::new();
    browser.downloads.restore(Vec::new(), 0);
    let mut new = browser.new_download();
    new.retry_credentials = Some(DownloadCredentials::SameOrigin);
    let id = browser.downloads.add(new);

    let cancel_and_retry = |browser: &mut Browser| {
        browser.downloads.cancel(id);
        let actions = browser.actions();
        browser.wake(&actions);
        browser.downloads.retry(id, false);
        browser.request()
    };
    let request = cancel_and_retry(&mut browser);
    assert!(request.includes_credentials);
    browser.respond(&request, 302, &[("Location", "https://b.test/")]);
    let request = browser.request();
    assert!(!request.includes_credentials);
    browser.respond_splittable(&request);
    let record = last_record(browser.actions()).unwrap();

    browser.downloads = Downloads::new(Box::new(browser.host.clone()));
    browser.downloads.restore(vec![record], 0);
    let request = cancel_and_retry(&mut browser);
    assert_eq!(request.url.as_str(), "http://a.test/file");
    assert!(request.includes_credentials);
}

#[test]
fn records_are_only_made_of_downloads_that_can_go_on() {
    let mut browser = Browser::new();
    browser.downloads.restore(Vec::new(), 0);
    let mut new = browser.new_download();
    new.is_private = true;
    let (private, request) = browser.start(new);
    browser.respond_splittable(&request);
    assert!(last_record(browser.actions()).is_none());
    let (other, request) = browser.start(browser.new_download());
    browser.respond(&request, 200, &[("Content-Length", "10")]);
    assert!(last_record(browser.actions()).is_none());
    let (id, _) = browser.start_split();

    browser.downloads.cancel_unresumable();
    assert_eq!(browser.get(private).status, DownloadStatus::Canceled);
    assert_eq!(browser.get(other).status, DownloadStatus::Canceled);
    assert_eq!(browser.get(id).status, DownloadStatus::InProgress);
}

#[test]
fn a_first_response_that_breaks_off_goes_on_where_it_did() {
    for (received, expected_range) in [(1000, Some("bytes=1000-2097151")), (0, None)] {
        let mut browser = Browser::new();
        let (id, requests) = browser.start_split();
        browser.actions();
        browser.receive(&requests[0], 0, received);
        browser.finish(&requests[0], received, Some("Connection lost"));
        let first = browser.request();
        assert_eq!(first.range.as_deref(), expected_range);

        if received > 0 {
            browser.respond_with_range(&first);
        } else {
            browser.respond_splittable(&first);
        }
        browser.receive(&first, received, 2 * MIB - received);
        for (request, start) in requests[1..].iter().zip([2 * MIB, 4 * MIB, 6 * MIB]) {
            browser.respond_with_range(request);
            browser.receive(request, start, 2 * MIB);
        }
        assert_eq!(browser.get(id).status, DownloadStatus::Completed);
        assert_eq!(
            std::fs::read(browser.directory.join("file.bin")).unwrap(),
            body(0, SIZE)
        );
    }
}
