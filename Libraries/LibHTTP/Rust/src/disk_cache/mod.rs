/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The HTTP cache that is kept on disk: a file for each stored response, and an index of them in a SQL database.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Instant;

use crate::cache::{
    CacheDigest, CacheLifetimeStatus, CacheMode, DEFAULT_MAXIMUM_DISK_CACHE_SIZE, TEST_CACHE_ENABLED_HEADER,
    cache_lifetime_status, calculate_age, calculate_freshness_lifetime, compute_current_time_offset_for_testing,
    contains_cache_control_directive, create_cache_key, has_preconditions, is_cacheable_request, path_for_cache_entry,
    request_permits_stale_responses,
};
use crate::header_list::{HeaderList, HeaderListView};
use ak::time::{Duration, UnixDateTime};

mod entry;
mod index;
mod sqlite;

#[cfg(test)]
mod tests;

#[cfg(unix)]
pub use entry::transfer_file_through_socket;
pub use entry::{
    CacheEntryBodyFile, CacheEntryReader, CacheEntryWriter, CacheFooter, CacheHeader, RevalidationType, SendProgress,
    string_hash,
};
pub use index::{CacheIndex, Entry as CacheIndexEntry, OnEntryRemoved};
pub use sqlite::{Database, Migration, MigrationMode, MigrationOutcome, Row, Statement, Value};

use entry::OpenEntryState;

/// Increment this version when a breaking change is made to the cache entry file format.
/// Index-only schema changes are handled by the CacheIndex schema migrations instead.
pub const CACHE_VERSION: u32 = 1;

const INDEX_DATABASE: &str = "INDEX";

#[derive(Debug)]
pub enum Error {
    Message(&'static str),
    Io(std::io::Error),
    Database(String),
    NotADatabase,
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Message(message) => formatter.write_str(message),
            Self::Io(error) => error.fmt(formatter),
            Self::Database(message) => formatter.write_str(message),
            Self::NotADatabase => formatter.write_str("file is not a database"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskCacheSettings {
    pub maximum_size: u64,
}

impl Default for DiskCacheSettings {
    fn default() -> Self {
        Self {
            maximum_size: DEFAULT_MAXIMUM_DISK_CACHE_SIZE,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheSizes {
    pub since_requested_time: u64,
    pub total: u64,
}

/// Total bytes of entries last accessed in the time bucket starting at last_access_time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CacheAccessBucket {
    pub last_access_time: UnixDateTime,
    pub size: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CacheStatus {
    #[default]
    Unknown,
    NotCached,
    WrittenToCache,
    ReadFromCache,
}

/// A request that has a cache entry open, or waits for one to close.
///
/// NB: The disk cache may call `is_revalidation_request()` and `last_activity_time()` of a request that has an entry
///     open whenever another request asks it for an entry of the same URL and method.
pub trait CacheRequest {
    fn is_revalidation_request(&self) -> bool;

    /// The cache entry that the request was told to wait for is closed, so the request may ask for an entry again.
    fn notify_request_unblocked(&self);

    /// The time when this request last made progress. The disk cache reads this to distinguish a request that's still
    /// filling or revalidating an entry (however slowly) from one that's stalled and will never release the entry.
    fn last_activity_time(&self) -> Option<Instant> {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Normal,

    /// In test mode, we only enable caching of responses on a per-request basis, signified by a request header. The
    /// response headers will include some status on how the request was handled.
    Testing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenMode {
    Read,
    Revalidate,
}

/// Another request has the cache entry open. The request that asked for it is told when the entry closes, with
/// `CacheRequest::notify_request_unblocked()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CacheHasOpenEntry;

/// Runs a function later, once whatever is running now is done.
pub type DeferredInvoke = Box<dyn Fn(Box<dyn FnOnce()>)>;

struct OpenCacheEntry {
    entry: Rc<OpenEntryState>,
    request: Weak<dyn CacheRequest>,
}

struct State {
    index: CacheIndex,

    open_cache_entries: HashMap<CacheDigest, Vec<OpenCacheEntry>>,
    requests_waiting_completion: HashMap<CacheDigest, Vec<Weak<dyn CacheRequest>>>,

    // The requests to tell that the entry they waited for is closed, once the state is no longer in use.
    unblocked_requests: Vec<Weak<dyn CacheRequest>>,

    on_estimated_size_change: Option<Rc<dyn Fn()>>,
}

struct Shared {
    mode: Mode,
    cache_directory: PathBuf,
    deferred_invoke: DeferredInvoke,

    // Set by the index when the estimated size changes, which the callback for it is told once the state is no longer
    // in use.
    estimated_size_changed: Rc<Cell<bool>>,

    state: RefCell<State>,
}

/// The disk cache, or rather a reference to it: clones are the same cache. The cache is there for as long as any of
/// them, or any cache entry that a request holds, is.
#[derive(Clone)]
pub struct DiskCache {
    shared: Rc<Shared>,
}

fn cache_directory_for_mode(mode: Mode) -> &'static str {
    match mode {
        Mode::Normal => "Cache",
        Mode::Testing => "TestCache",
    }
}

fn is_cache_only_request(cache_mode: CacheMode, request_headers: &HeaderList) -> bool {
    cache_mode == CacheMode::OnlyIfCached
        || request_headers
            .get(b"Cache-Control")
            .is_some_and(|cache_control| contains_cache_control_directive(&cache_control, b"only-if-cached"))
}

fn remove_entry_file(cache_directory: &Path, cache_key: &CacheDigest, vary_key: &CacheDigest) -> Result<(), Error> {
    remove_file_if_present(&path_for_cache_entry(cache_directory, cache_key, vary_key))
}

fn remove_file_if_present(path: &Path) -> Result<(), Error> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

// A process can exit before indexing a response, even after renaming its temporary
// file. A subsequent clear must find both kinds of unfinished writes.
fn remove_unindexed_responses(cache_directory: &Path, retained_files: &HashSet<String>) -> Result<(), Error> {
    let mut result = Ok(());
    for entry in std::fs::read_dir(cache_directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        // Cache entry names are 32 lowercase hexadecimal digits, optionally followed by ".tmp".
        let stem = name.strip_suffix(".tmp").unwrap_or(name);
        if stem.len() == 32
            && stem.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            && !retained_files.contains(name)
            && let Err(error) = remove_file_if_present(&entry.path())
        {
            result = Err(error);
        }
    }
    result
}

fn mark_open_entries_for_deletion(
    open_cache_entries: &HashMap<CacheDigest, Vec<OpenCacheEntry>>,
    cache_key: &CacheDigest,
) {
    for open_entry in open_cache_entries.get(cache_key).into_iter().flatten() {
        open_entry.entry.marked_for_deletion.set(true);
    }
}

impl DiskCache {
    /// The directory below the cache root that a cache of this mode keeps everything in. The process that launches the
    /// one with the cache needs it to say what that one may write to.
    pub fn directory_for(mode: Mode, cache_root: &Path) -> PathBuf {
        cache_root.join(cache_directory_for_mode(mode))
    }

    /// Opens the cache below a cache root, or gives nothing if a newer version of Ladybird made the cache that is
    /// there.
    ///
    /// The cache tells requests that the entry they waited for is closed through `deferred_invoke`, so that they are
    /// told outside of whatever closed the entry.
    pub fn create(
        mode: Mode,
        cache_root: &Path,
        deferred_invoke: impl Fn(Box<dyn FnOnce()>) + 'static,
    ) -> Result<Option<Self>, Error> {
        let cache_directory = Self::directory_for(mode, cache_root);

        // Start with a clean slate in test mode. The index is in-memory, but the cache files themselves are leftover.
        // The directory itself stays, as whoever launched this process may have set it up for the sandbox of this
        // process, and a new directory in its place would not be set up.
        if mode == Mode::Testing
            && let Ok(leftovers) = std::fs::read_dir(&cache_directory)
        {
            for leftover in leftovers.flatten() {
                let path = leftover.path();
                let _ = if leftover.file_type().is_ok_and(|file_type| file_type.is_dir()) {
                    std::fs::remove_dir_all(path)
                } else {
                    std::fs::remove_file(path)
                };
            }
        }

        std::fs::create_dir_all(&cache_directory)?;

        let database = match mode {
            Mode::Normal => match Database::create(&cache_directory, INDEX_DATABASE) {
                // A new index that the disk did not have yet when the power failed is left as a file of zeros.
                Err(Error::NotADatabase) => {
                    Database::remove(&cache_directory, INDEX_DATABASE)?;
                    Database::create(&cache_directory, INDEX_DATABASE)?
                }
                result => result?,
            },
            Mode::Testing => Database::create_memory_backed()?,
        };

        if CacheIndex::migrate_schema(&database, MigrationMode::Apply)? == MigrationOutcome::DatabaseTooNew {
            // Entry file names are derived from the cache key, so writing into the existing cache directory without its
            // index would corrupt entries the newer build's index refers to. (A fresh memory-backed database always
            // migrates, so this is necessarily Mode::Normal.)
            eprintln!(
                "Disk cache index was created by a newer Ladybird version; disabling disk cache for this session"
            );
            return Ok(None);
        }

        let mut index = CacheIndex::create(&database, &cache_directory)?;

        let estimated_size_changed = Rc::new(Cell::new(false));
        index.on_total_estimated_size_change = Some(Box::new({
            let estimated_size_changed = Rc::clone(&estimated_size_changed);
            move || estimated_size_changed.set(true)
        }));

        Ok(Some(Self {
            shared: Rc::new(Shared {
                mode,
                cache_directory,
                deferred_invoke: Box::new(deferred_invoke),
                estimated_size_changed,
                state: RefCell::new(State {
                    index,
                    open_cache_entries: HashMap::new(),
                    requests_waiting_completion: HashMap::new(),
                    unblocked_requests: Vec::new(),
                    on_estimated_size_change: None,
                }),
            }),
        }))
    }

    pub fn remove(mode: Mode, cache_root: &Path) {
        let _ = std::fs::remove_dir_all(Self::directory_for(mode, cache_root));
    }

    pub fn mode(&self) -> Mode {
        self.shared.mode
    }

    pub fn cache_directory(&self) -> &Path {
        &self.shared.cache_directory
    }

    /// Runs a function with the state of the cache, and then, with the state no longer in use, tells whoever the
    /// function left something to tell. The function must not get to the state any other way.
    fn with_state<Output>(&self, function: impl FnOnce(&mut State) -> Output) -> Output {
        let (output, on_estimated_size_change, unblocked_requests) = {
            let mut state = self.shared.state.borrow_mut();
            let output = function(&mut state);

            let on_estimated_size_change = if self.shared.estimated_size_changed.replace(false) {
                state.on_estimated_size_change.clone()
            } else {
                None
            };

            (
                output,
                on_estimated_size_change,
                std::mem::take(&mut state.unblocked_requests),
            )
        };

        if let Some(on_estimated_size_change) = on_estimated_size_change {
            on_estimated_size_change();
        }

        // FIXME: This creates a bit of a first-past-the-post situation if a resumed request causes other pending
        //        requests to become delayed again. We may want to come up with some method to control the order of
        //        resumed requests.
        if !unblocked_requests.is_empty() {
            // We defer resuming requests to ensure we are outside of whatever closed the entry. For example, a request
            // that is handed response data flushes pending HTTP headers to the disk cache. If that does not succeed,
            // we delete the cache entry, and end up here. The request that waited must not start inside of that.
            (self.shared.deferred_invoke)(Box::new(move || {
                for request in unblocked_requests {
                    if let Some(request) = request.upgrade() {
                        request.notify_request_unblocked();
                    }
                }
            }));
        }

        output
    }

    /// Every entry belongs to a partition, and a request finds only the entries of its own partition. The URL is
    /// serialized without its fragment.
    ///
    /// Gives nothing if the response to the request is not to be stored.
    pub fn create_entry(
        &self,
        request: &Rc<dyn CacheRequest>,
        partition: &[u16],
        url: &str,
        method: &[u8],
        request_headers: &HeaderList,
        request_start_time: UnixDateTime,
    ) -> Result<Option<CacheEntryWriter>, CacheHasOpenEntry> {
        if !is_cacheable_request(method, request_headers) {
            return Ok(None);
        }

        if self.shared.mode == Mode::Testing && !request_headers.contains(TEST_CACHE_ENABLED_HEADER.as_bytes()) {
            return Ok(None);
        }

        let cache_key = create_cache_key(partition, url.as_bytes(), method);

        if self.check_if_cache_has_open_entry(request, &cache_key, CheckReaderEntries::Yes) {
            return Err(CacheHasOpenEntry);
        }

        let current_time_offset_for_testing =
            compute_current_time_offset_for_testing(self.shared.mode == Mode::Testing, request_headers);
        let request_start_time = request_start_time + current_time_offset_for_testing;

        let Ok(cache_entry) = CacheEntryWriter::create(
            self,
            &cache_key,
            url.to_owned(),
            request_start_time,
            current_time_offset_for_testing,
        ) else {
            return Ok(None);
        };

        self.add_open_entry(cache_entry.open_state(), request);

        Ok(Some(cache_entry))
    }

    fn discard_unreadable_entry(&self, cache_key: &CacheDigest, vary_key: &CacheDigest) {
        self.with_state(|state| state.index.remove_entry(cache_key, vary_key));
    }

    /// Gives the stored response that the request may use, or nothing if there is none. The URL is serialized without
    /// its fragment.
    #[allow(clippy::too_many_arguments)]
    pub fn open_entry(
        &self,
        request: &Rc<dyn CacheRequest>,
        partition: &[u16],
        url: &str,
        method: &[u8],
        request_headers: &HeaderList,
        cache_mode: CacheMode,
        open_mode: OpenMode,
    ) -> Result<Option<CacheEntryReader>, CacheHasOpenEntry> {
        if cache_mode == CacheMode::Reload {
            return Ok(None);
        }
        if !is_cacheable_request(method, request_headers) {
            return Ok(None);
        }

        // AD-HOC: Client preconditions could make a 304 refer to a different representation. Let the origin evaluate
        //         them.
        if has_preconditions(request_headers) {
            return Ok(None);
        }

        let cache_key = create_cache_key(partition, url.as_bytes(), method);

        let check_reader_entries = match open_mode {
            OpenMode::Read => CheckReaderEntries::No,
            OpenMode::Revalidate => CheckReaderEntries::Yes,
        };
        if self.check_if_cache_has_open_entry(request, &cache_key, check_reader_entries) {
            return Err(CacheHasOpenEntry);
        }

        let index_entry = self.with_state(|state| {
            state.index.find_entry(&cache_key, request_headers).map(|index_entry| {
                (
                    index_entry.vary_key,
                    index_entry.response_headers.clone(),
                    index_entry.data_size,
                    index_entry.request_time,
                    index_entry.response_time,
                    index_entry.sent_authorization,
                    index_entry.is_of_an_earlier_session,
                )
            })
        });
        let Some((
            vary_key,
            response_headers,
            data_size,
            request_time,
            response_time,
            sent_authorization,
            is_of_an_earlier_session,
        )) = index_entry
        else {
            return Ok(None);
        };
        // AD-HOC: The credentials of a session end with it, so a response to credentials that an earlier session stored
        //         is validated before it is used.
        let validates_for_credentials = sent_authorization && is_of_an_earlier_session;
        if validates_for_credentials && is_cache_only_request(cache_mode, request_headers) {
            return Ok(None);
        }

        let Ok(mut cache_entry) = CacheEntryReader::create(
            self,
            &cache_key,
            &vary_key,
            url,
            response_headers,
            data_size,
            sent_authorization,
        ) else {
            self.discard_unreadable_entry(&cache_key, &vary_key);
            return Ok(None);
        };

        // Older versions stored responses that ask for credentials.
        if matches!(cache_entry.status_code(), 401 | 407) {
            drop(cache_entry);
            self.discard_unreadable_entry(&cache_key, &vary_key);
            return Ok(None);
        }

        let current_time_offset_for_testing =
            compute_current_time_offset_for_testing(self.shared.mode == Mode::Testing, request_headers);

        let freshness_lifetime = calculate_freshness_lifetime(
            cache_entry.status_code(),
            cache_entry.response_headers(),
            current_time_offset_for_testing,
        );
        let current_age = calculate_age(
            cache_entry.response_headers(),
            request_time,
            response_time,
            current_time_offset_for_testing,
        );

        let revalidate_cache_entry = |cache_entry: &mut CacheEntryReader| {
            // We will hold an exclusive lock on the cache entry for revalidation requests.
            if self.check_if_cache_has_open_entry(request, &cache_key, CheckReaderEntries::Yes) {
                return Err(CacheHasOpenEntry);
            }

            cache_entry.set_revalidation_type(RevalidationType::MustRevalidate);
            Ok(())
        };

        match cache_lifetime_status(
            request_headers,
            cache_entry.response_headers(),
            freshness_lifetime,
            current_age,
        ) {
            CacheLifetimeStatus::Fresh => {
                if cache_mode == CacheMode::NoCache || validates_for_credentials {
                    let response_headers = cache_entry.response_headers();
                    if !response_headers.contains(b"ETag") && !response_headers.contains(b"Last-Modified") {
                        return Ok(None);
                    }

                    revalidate_cache_entry(&mut cache_entry)?;
                } else if open_mode == OpenMode::Revalidate {
                    // This should be rare, but it's possible for client A to revalidate the request while client B is
                    // waiting. In that case, there is no work for client B to do.
                    return Ok(None);
                }
            }

            CacheLifetimeStatus::Expired => {
                if validates_for_credentials || !request_permits_stale_responses(cache_mode, request_headers) {
                    cache_entry.remove();

                    return Ok(None);
                }
            }

            CacheLifetimeStatus::MustRevalidate => {
                // NB: The "force-cache" and "only-if-cached" cache modes use a stored response "not paying attention to
                //     staleness", which includes responses that must be revalidated.
                if (validates_for_credentials || !request_permits_stale_responses(cache_mode, request_headers))
                    && open_mode == OpenMode::Read
                {
                    revalidate_cache_entry(&mut cache_entry)?;
                }
            }

            CacheLifetimeStatus::StaleWhileRevalidate => {
                if validates_for_credentials && open_mode == OpenMode::Read {
                    revalidate_cache_entry(&mut cache_entry)?;
                } else if !request_permits_stale_responses(cache_mode, request_headers) && open_mode == OpenMode::Read {
                    cache_entry.set_revalidation_type(RevalidationType::StaleWhileRevalidate);
                }
            }
        }

        self.add_open_entry(cache_entry.open_state(), request);

        Ok(Some(cache_entry))
    }

    fn add_open_entry(&self, entry: &Rc<OpenEntryState>, request: &Rc<dyn CacheRequest>) {
        entry.is_open.set(true);

        self.with_state(|state| {
            state
                .open_cache_entries
                .entry(entry.cache_key)
                .or_default()
                .push(OpenCacheEntry {
                    entry: Rc::clone(entry),
                    request: Rc::downgrade(request),
                });
        });
    }

    fn check_if_cache_has_open_entry(
        &self,
        request: &Rc<dyn CacheRequest>,
        cache_key: &CacheDigest,
        check_reader_entries: CheckReaderEntries,
    ) -> bool {
        // FIXME: We purposefully do not use the vary key here, as we do not yet have it when creating a
        //        CacheEntryWriter (we can only compute it once we receive the response headers). We could come up with
        //        a more sophisticated cache entry lock that allows concurrent writes to cache entries with different
        //        vary keys. But for now, we lock based on the cache key alone (i.e. URL and method).

        // NB: The requests are asked about themselves with the state no longer in use.
        let open_entries: Vec<(bool, Weak<dyn CacheRequest>)> = self
            .shared
            .state
            .borrow()
            .open_cache_entries
            .get(cache_key)
            .into_iter()
            .flatten()
            .map(|open_entry| (open_entry.entry.is_writer, Weak::clone(&open_entry.request)))
            .collect();

        // We allow concurrent readers unless another reader is open for revalidation. That reader will issue the
        // network request, which may then result in the cache entry being updated or deleted.
        let has_open_entry = open_entries.into_iter().any(|(is_writer, open_request)| {
            is_writer
                || check_reader_entries == CheckReaderEntries::Yes
                || open_request
                    .upgrade()
                    .is_some_and(|open_request| open_request.is_revalidation_request())
        });

        if has_open_entry {
            self.with_state(|state| {
                state
                    .requests_waiting_completion
                    .entry(*cache_key)
                    .or_default()
                    .push(Rc::downgrade(request));
            });
        }

        has_open_entry
    }

    /// The time when any request holding open a cache entry for this URL and method last made progress, or nothing, if
    /// no such request reports any. A request waiting on that entry reads it to judge whether the holder has stalled.
    pub fn last_activity_time_of_open_entries(&self, partition: &[u16], url: &str, method: &[u8]) -> Option<Instant> {
        let cache_key = create_cache_key(partition, url.as_bytes(), method);

        // NB: The requests are asked about themselves with the state no longer in use.
        let open_requests: Vec<Weak<dyn CacheRequest>> = self
            .shared
            .state
            .borrow()
            .open_cache_entries
            .get(&cache_key)?
            .iter()
            .map(|open_entry| Weak::clone(&open_entry.request))
            .collect();

        open_requests
            .into_iter()
            .filter_map(|open_request| open_request.upgrade()?.last_activity_time())
            .max()
    }

    pub fn remove_entries_exceeding_cache_limit(&self) {
        self.with_state(|state| {
            let State {
                index,
                open_cache_entries,
                ..
            } = state;

            index.remove_entries_exceeding_cache_limit(&mut |cache_key, _| {
                mark_open_entries_for_deletion(open_cache_entries, cache_key);
            });
        });
    }

    pub(crate) fn remove_variants_exceeding_limit(&self, cache_key: &CacheDigest, vary_key_to_keep: &CacheDigest) {
        self.with_state(|state| {
            let State {
                index,
                open_cache_entries,
                ..
            } = state;

            index.remove_variants_exceeding_limit(cache_key, vary_key_to_keep, &mut |cache_key, _| {
                mark_open_entries_for_deletion(open_cache_entries, cache_key);
            });
        });
    }

    pub fn set_maximum_disk_cache_size(&self, maximum_disk_cache_size: u64) {
        self.with_state(|state| state.index.set_maximum_disk_cache_size(maximum_disk_cache_size));
    }

    pub fn estimate_cache_size_accessed_since(&self, since: UnixDateTime) -> CacheSizes {
        self.with_state(|state| state.index.estimate_cache_size_accessed_since(since))
    }

    pub fn remove_entries_accessed_since(&self, since: UnixDateTime) -> Result<(), Error> {
        self.with_state(|state| {
            let State {
                index,
                open_cache_entries,
                ..
            } = state;

            // A clear cancels all in-flight writers. Only finished entries have an access time.
            for open_entry in open_cache_entries.values().flatten() {
                if open_entry.entry.is_writer {
                    open_entry.entry.cancel_write();
                }
            }

            let retained_files = index.remove_entries_accessed_since(since, |cache_key, vary_key| {
                mark_open_entries_for_deletion(open_cache_entries, cache_key);
                remove_entry_file(&self.shared.cache_directory, cache_key, vary_key)
            })?;
            remove_unindexed_responses(&self.shared.cache_directory, &retained_files)
        })
    }

    /// Supports least-recently-used eviction across disk caches sharing one size limit.
    pub fn access_profile(&self, granularity: Duration) -> Vec<CacheAccessBucket> {
        self.with_state(|state| state.index.access_profile(granularity))
    }

    pub fn remove_entries_accessed_before(&self, before: UnixDateTime) {
        self.with_state(|state| {
            let State {
                index,
                open_cache_entries,
                ..
            } = state;

            index.remove_entries_accessed_before(before, &mut |cache_key, _| {
                mark_open_entries_for_deletion(open_cache_entries, cache_key);
            });
        });
    }

    pub fn estimated_size(&self) -> u64 {
        self.shared.state.borrow().index.total_estimated_size()
    }

    /// Sets what to call when the estimated size of the cache has changed. It is called once for all the changes that
    /// one thing done to the cache makes, when that is done.
    pub fn set_on_estimated_size_change(&self, callback: Option<Box<dyn Fn()>>) {
        self.shared.state.borrow_mut().on_estimated_size_change = callback.map(Rc::from);
    }

    // https://httpwg.org/specs/rfc9111.html#invalidation
    /// The URL is serialized without its fragment.
    pub fn invalidate(&self, partition: &[u16], url: &str) {
        // "Invalidate" means that the cache will either remove all stored responses whose target URI matches the given
        // URI or mark them as "invalid" and in need of a mandatory validation before they can be sent in response to a
        // subsequent request.
        self.with_state(|state| {
            let State {
                index,
                open_cache_entries,
                ..
            } = state;

            for method in [b"GET".as_slice(), b"HEAD"] {
                let cache_key = create_cache_key(partition, url.as_bytes(), method);

                mark_open_entries_for_deletion(open_cache_entries, &cache_key);
                index.remove_entries_for_cache_key(&cache_key);
            }
        });
    }

    fn remove_entries_selected_by(&self, cache_key: &CacheDigest, request_headers: &HeaderList) {
        self.with_state(|state| {
            let State {
                index,
                open_cache_entries,
                ..
            } = state;

            index.remove_entries_selected_by(cache_key, request_headers, &mut |cache_key, _| {
                mark_open_entries_for_deletion(open_cache_entries, cache_key);
            });
        });
    }

    fn cache_entry_closed(&self, cache_entry: &Rc<OpenEntryState>) {
        self.close_entry(cache_entry);
    }

    /// Leaves writers for the request to finish or discard.
    pub fn close_entries_read_by(&self, request: &dyn CacheRequest) {
        let entries_to_close: Vec<Rc<OpenEntryState>> = self
            .shared
            .state
            .borrow()
            .open_cache_entries
            .values()
            .flatten()
            .filter(|open_entry| {
                std::ptr::addr_eq(Weak::as_ptr(&open_entry.request), std::ptr::from_ref(request))
                    && !open_entry.entry.is_writer
            })
            .map(|open_entry| Rc::clone(&open_entry.entry))
            .collect();

        for cache_entry in &entries_to_close {
            self.close_entry(cache_entry);
        }
    }

    fn close_entry(&self, cache_entry: &Rc<OpenEntryState>) {
        cache_entry.is_open.set(false);

        self.with_state(|state| {
            let cache_key = cache_entry.cache_key;

            let Some(open_entries) = state.open_cache_entries.get_mut(&cache_key) else {
                return;
            };

            if let Some(index) = open_entries
                .iter()
                .position(|open_entry| Rc::ptr_eq(&open_entry.entry, cache_entry))
            {
                open_entries.remove(index);
            }
            if !open_entries.is_empty() {
                return;
            }

            state.open_cache_entries.remove(&cache_key);

            if let Some(pending_requests) = state.requests_waiting_completion.remove(&cache_key) {
                state.unblocked_requests.extend(pending_requests);
            }
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CheckReaderEntries {
    No,
    Yes,
}
