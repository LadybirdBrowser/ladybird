/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use super::sqlite::{Database, Migration, MigrationMode, MigrationOutcome, Row, Statement, Value};
use super::{CACHE_VERSION, CacheAccessBucket, CacheSizes, Error};
use crate::cache::{
    CacheDigest, DEFAULT_MAXIMUM_DISK_CACHE_SIZE, MAXIMUM_CACHE_ENTRY_VARIANT_COUNT,
    compute_maximum_disk_cache_entry_size, compute_maximum_disk_cache_size, create_vary_key,
    is_header_exempted_from_storage, path_for_cache_entry,
};
use crate::header::Header;
use crate::header_list::{HeaderList, HeaderListView};
use ak::time::{Duration, UnixDateTime};

const INDEX_SCHEMA_BASELINE_VERSION: u32 = 5;
const INDEX_SCHEMA_SENT_AUTHORIZATION_VERSION: u32 = 6;

// The index schema version is independent of the cache version: index-only schema changes append a migration here
// without invalidating the cache entries on disk. Entry files embed the cache version in their headers and are
// validated when read, so an entry format break must append a migration that deletes the index rows referencing the
// now-unreadable entries.
const _: () = assert!(
    CACHE_VERSION == 1,
    "Bumping the cache version requires appending a CacheIndex migration that deletes the index rows referencing the old entry format"
);

fn decode_cache_key_from_database(stored_key: &[u8]) -> Option<CacheDigest> {
    Some(CacheDigest {
        bytes: stored_key.try_into().ok()?,
    })
}

fn serialize_headers(headers: &HeaderList) -> Vec<u8> {
    let mut serialized_headers = Vec::new();

    for header in headers.headers() {
        serialized_headers.extend_from_slice(&header.name);
        serialized_headers.push(b':');
        serialized_headers.extend_from_slice(&header.value);
        serialized_headers.push(b'\n');
    }

    serialized_headers
}

fn deserialize_headers(serialized_headers: &[u8]) -> HeaderList {
    let mut headers = HeaderList::new();

    for serialized_header in serialized_headers
        .split(|&byte| byte == b'\n')
        .filter(|serialized_header| !serialized_header.is_empty())
    {
        let Some(index) = serialized_header.iter().position(|&byte| byte == b':') else {
            continue;
        };

        let name = &serialized_header[..index];
        if is_header_exempted_from_storage(name) {
            continue;
        }

        let value = &serialized_header[index + 1..];
        headers.append(Header::new(name, value));
    }

    headers
}

fn without_headers_exempted_from_storage(headers: &HeaderList) -> HeaderList {
    let mut headers = headers.clone();
    headers.delete_all_matching(|header| is_header_exempted_from_storage(&header.name));
    headers
}

fn remove_cache_entry_files(cache_directory: &Path, cache_key: &CacheDigest, vary_key: &CacheDigest) {
    let _ = std::fs::remove_file(path_for_cache_entry(cache_directory, cache_key, vary_key));
}

fn compute_free_disk_space(path: &Path) -> Result<u64, Error> {
    #[cfg(unix)]
    {
        let path = std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()))
            .map_err(|_| Error::Message("Cache directory contains an embedded NUL"))?;

        let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: The path is a C string, and statvfs() fills in what the pointer is to.
        if unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        // SAFETY: statvfs() succeeded, so it filled this in.
        let stats = unsafe { stats.assume_init() };

        // NB: The types of these differ between systems.
        #[allow(clippy::unnecessary_cast)]
        Ok((stats.f_bavail as u64).wrapping_mul(stats.f_frsize as u64))
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetDiskFreeSpaceExW(
                directory_name: *const u16,
                free_bytes_available_to_caller: *mut u64,
                total_number_of_bytes: *mut u64,
                total_number_of_free_bytes: *mut u64,
            ) -> i32;
        }

        let path: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        if path[..path.len() - 1].contains(&0) {
            return Err(Error::Message("Cache directory contains an embedded NUL"));
        }

        let mut free_bytes = 0;
        // SAFETY: The path ends in a NUL, and the call writes how much the caller may use to the place that it is
        //         given. It leaves out the totals that it has no place for.
        let result = unsafe {
            GetDiskFreeSpaceExW(
                path.as_ptr(),
                &raw mut free_bytes,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if result == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(free_bytes)
    }
    #[cfg(not(any(unix, windows)))]
    {
        // FIXME: Ask the system how much space is free where the path is.
        let _ = path;
        Err(Error::Message("Unable to compute the free disk space"))
    }
}

/// What the index holds about a cache entry.
#[derive(Clone, Debug)]
pub struct Entry {
    pub vary_key: CacheDigest,

    pub url: String,
    pub request_headers: HeaderList,
    pub response_headers: HeaderList,
    pub data_size: u64,
    pub serialized_request_headers_size: u64,
    pub serialized_response_headers_size: u64,

    pub request_time: UnixDateTime,
    pub response_time: UnixDateTime,
    pub last_access_time: UnixDateTime,

    pub sent_authorization: bool,
    pub is_of_an_earlier_session: bool,
}

struct Statements {
    insert_entry: Rc<Statement>,
    remove_entry: Rc<Statement>,
    remove_entries_exceeding_cache_limit: Rc<Statement>,
    entries_accessed_since: Rc<Statement>,
    remove_entries_accessed_since: Rc<Statement>,
    remove_entries_accessed_before: Rc<Statement>,
    remove_all_entries: Rc<Statement>,
    select_entries: Rc<Statement>,
    update_response_headers: Rc<Statement>,
    update_last_access_time: Rc<Statement>,
    estimate_cache_size_accessed_since: Rc<Statement>,
    select_access_profile: Rc<Statement>,
}

struct Limits {
    free_disk_space: u64,
    maximum_disk_cache_size: i64,
    maximum_disk_cache_entry_size: i64,
}

/// How many cache keys the index holds the entries of in memory. It reads those of any other from the database.
pub(super) const MAXIMUM_LOADED_CACHE_KEY_COUNT: usize = 512;

/// The entries of a cache key, as the database has them.
struct LoadedEntries {
    entries: Vec<Entry>,
    last_use: u64,
}

/// Called with the cache key and the vary key of each entry that the index removes.
pub type OnEntryRemoved<'a> = &'a mut dyn FnMut(&CacheDigest, &CacheDigest);

/// The cache index is a SQL database containing metadata about each cache entry. An entry in the index is created once
/// the entire cache entry has been successfully written to disk.
pub struct CacheIndex {
    statements: Statements,

    /// The entries of the cache keys used last.
    loaded_entries: HashMap<CacheDigest, LoadedEntries>,
    last_use: u64,

    /// The cache key and the vary key of each entry that this session stored with credentials and that was unloaded
    /// since, which the database does not tell from one of an earlier session.
    unloaded_entries_with_credentials_of_this_session: HashSet<(CacheDigest, CacheDigest)>,

    limits: Limits,
    total_estimated_size: i64,

    pub on_total_estimated_size_change: Option<Box<dyn FnMut()>>,
}

impl CacheIndex {
    pub fn migrate_schema(database: &Database, mode: MigrationMode) -> Result<MigrationOutcome, Error> {
        let migrations = [
            Migration {
                version: INDEX_SCHEMA_BASELINE_VERSION,
                sql: r"
                CREATE TABLE IF NOT EXISTS CacheIndex (
                    cache_key BLOB,
                    vary_key BLOB,
                    url TEXT,
                    request_headers BLOB,
                    response_headers BLOB,
                    data_size INTEGER,
                    request_time INTEGER,
                    response_time INTEGER,
                    last_access_time INTEGER,
                    PRIMARY KEY(cache_key, vary_key)
                );
            ",
            },
            Migration {
                version: INDEX_SCHEMA_SENT_AUTHORIZATION_VERSION,
                sql: "ALTER TABLE CacheIndex ADD COLUMN sent_authorization INTEGER NOT NULL DEFAULT 0;",
            },
        ];

        database.migrate("CacheIndex", &migrations, mode)
    }

    pub fn create(database: &Database, cache_directory: &Path) -> Result<Self, Error> {
        let prepare_statement = |sql: &str| database.prepare_statement(sql).map(Rc::new);

        let statements = Statements {
            insert_entry: prepare_statement(
                "INSERT OR REPLACE INTO CacheIndex (cache_key, vary_key, url, request_headers, response_headers, data_size, request_time, response_time, last_access_time, sent_authorization) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?);",
            )?,
            remove_entry: prepare_statement(
                r"
                DELETE FROM CacheIndex
                WHERE cache_key = ? AND vary_key = ?
                RETURNING MAX(data_size, 0) + OCTET_LENGTH(request_headers) + OCTET_LENGTH(response_headers);
                ",
            )?,
            entries_accessed_since: prepare_statement(
                "SELECT cache_key, vary_key FROM CacheIndex WHERE ?1 OR last_access_time >= ?2;",
            )?,
            remove_entries_accessed_since: prepare_statement(
                r"
                DELETE FROM CacheIndex
                WHERE last_access_time >= ?
                RETURNING cache_key, vary_key, MAX(data_size, 0) + OCTET_LENGTH(request_headers) + OCTET_LENGTH(response_headers);
                ",
            )?,
            remove_entries_accessed_before: prepare_statement(
                r"
                DELETE FROM CacheIndex
                WHERE last_access_time < ?
                RETURNING cache_key, vary_key, MAX(data_size, 0) + OCTET_LENGTH(request_headers) + OCTET_LENGTH(response_headers);
                ",
            )?,
            remove_all_entries: prepare_statement("DELETE FROM CacheIndex;")?,
            select_entries: prepare_statement(
                "SELECT vary_key, url, request_headers, response_headers, data_size, request_time, response_time, last_access_time, sent_authorization FROM CacheIndex WHERE cache_key = ?;",
            )?,
            update_response_headers: prepare_statement(
                "UPDATE CacheIndex SET response_headers = ?, request_time = ?, response_time = ?, last_access_time = ?, sent_authorization = ? WHERE cache_key = ? AND vary_key = ?;",
            )?,
            update_last_access_time: prepare_statement(
                "UPDATE CacheIndex SET last_access_time = ? WHERE cache_key = ? AND vary_key = ?;",
            )?,
            remove_entries_exceeding_cache_limit: prepare_statement(
                r"
                WITH RankedCacheIndex AS (
                    SELECT
                        cache_key,
                        vary_key,
                        SUM(MAX(data_size, 0) + OCTET_LENGTH(request_headers) + OCTET_LENGTH(response_headers))
                            OVER (
                                ORDER BY last_access_time DESC, cache_key, vary_key
                                ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW
                            )
                            AS cumulative_estimated_size
                    FROM CacheIndex
                )
                DELETE FROM CacheIndex
                WHERE (cache_key, vary_key) IN (
                    SELECT cache_key, vary_key
                    FROM RankedCacheIndex
                    WHERE cumulative_estimated_size > ?
                )
                RETURNING cache_key, vary_key, MAX(data_size, 0) + OCTET_LENGTH(request_headers) + OCTET_LENGTH(response_headers);
                ",
            )?,
            estimate_cache_size_accessed_since: prepare_statement(
                r"
                SELECT COALESCE(SUM(MAX(data_size, 0) + OCTET_LENGTH(request_headers) + OCTET_LENGTH(response_headers)), 0)
                FROM CacheIndex
                WHERE last_access_time >= ?;
                ",
            )?,
            select_access_profile: prepare_statement(
                r"
                SELECT last_access_time / ?1 * ?1 AS bucket, SUM(MAX(data_size, 0) + OCTET_LENGTH(request_headers) + OCTET_LENGTH(response_headers))
                FROM CacheIndex
                GROUP BY bucket
                ORDER BY bucket DESC;
                ",
            )?,
        };

        let select_total_estimated_size = prepare_statement(
            r"
            SELECT COALESCE(SUM(MAX(data_size, 0) + OCTET_LENGTH(request_headers) + OCTET_LENGTH(response_headers)), 0)
            FROM CacheIndex;
            ",
        )?;

        let free_disk_space = compute_free_disk_space(cache_directory)?;
        let maximum_disk_cache_size = compute_maximum_disk_cache_size(free_disk_space, DEFAULT_MAXIMUM_DISK_CACHE_SIZE);

        let limits = Limits {
            free_disk_space,
            maximum_disk_cache_size,
            maximum_disk_cache_entry_size: compute_maximum_disk_cache_entry_size(maximum_disk_cache_size),
        };

        let remove_malformed_entries = prepare_statement(
            r"
            DELETE FROM CacheIndex
            WHERE typeof(cache_key) != 'blob' OR typeof(vary_key) != 'blob' OR typeof(url) != 'text'
                OR OCTET_LENGTH(cache_key) != ?2 OR OCTET_LENGTH(vary_key) != ?2
                OR typeof(request_headers) != 'blob' OR typeof(response_headers) != 'blob'
                OR typeof(data_size) != 'integer' OR typeof(request_time) != 'integer' OR typeof(response_time) != 'integer' OR typeof(last_access_time) != 'integer'
                OR data_size NOT BETWEEN 0 AND ?1
            RETURNING cache_key, vary_key;
            ",
        )?;

        // NB: A failure to remove the malformed entries leaves them to be skipped when they are read.
        let _ = remove_malformed_entries.execute(
            &[
                Value::Integer(limits.maximum_disk_cache_size),
                Value::Integer(size_of::<CacheDigest>() as i64),
            ],
            |row| {
                let (Some(cache_key), Some(vary_key)) = removed_keys(row) else {
                    return;
                };

                remove_cache_entry_files(cache_directory, &cache_key, &vary_key);
            },
        );

        // Older versions stored the `Authorization` header of a request, and the credentials of its URL.
        let remove_entries_with_request_credentials = prepare_statement(
            r"
            DELETE FROM CacheIndex
            WHERE instr(lower(CAST(x'0A' || request_headers AS TEXT)), char(10) || 'authorization:') > 0
                OR instr(substr(url, instr(url, '://') + 3), '@')
                    BETWEEN 1 AND instr(substr(url, instr(url, '://') + 3) || '/', '/')
            RETURNING cache_key, vary_key;
            ",
        )?;

        let _ = remove_entries_with_request_credentials.execute(&[], |row| {
            let (Some(cache_key), Some(vary_key)) = removed_keys(row) else {
                return;
            };

            remove_cache_entry_files(cache_directory, &cache_key, &vary_key);
        });

        // NB: SQLite's signed sum can overflow; treat failure as a full cache to trigger eviction.
        let mut total_estimated_size = 0;
        if select_total_estimated_size
            .execute(&[], |row| total_estimated_size = row.integer(0))
            .is_err()
        {
            total_estimated_size = i64::MAX;
        }

        Ok(Self {
            statements,
            loaded_entries: HashMap::new(),
            last_use: 0,
            unloaded_entries_with_credentials_of_this_session: HashSet::new(),
            limits,
            total_estimated_size,
            on_total_estimated_size_change: None,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_entry(
        &mut self,
        cache_key: &CacheDigest,
        vary_key: &CacheDigest,
        url: &str,
        request_headers: &HeaderList,
        response_headers: &HeaderList,
        data_size: u64,
        request_time: UnixDateTime,
        response_time: UnixDateTime,
        sent_stored_authorization: bool,
    ) -> Result<(), Error> {
        let now = UnixDateTime::now();

        let sent_authorization = sent_stored_authorization || request_headers.contains(b"Authorization");
        let mut request_headers = without_headers_exempted_from_storage(request_headers);
        // The credentials that a request sent are not kept on disk.
        request_headers.delete_all_matching(|header| header.name.eq_ignore_ascii_case(b"Authorization"));
        let response_headers = without_headers_exempted_from_storage(response_headers);

        let serialized_request_headers = serialize_headers(&request_headers);
        let serialized_response_headers = serialize_headers(&response_headers);

        let entry = Entry {
            vary_key: *vary_key,
            url: url.to_owned(),
            request_headers,
            response_headers,
            data_size,
            serialized_request_headers_size: serialized_request_headers.len() as u64,
            serialized_response_headers_size: serialized_response_headers.len() as u64,
            request_time,
            response_time,
            last_access_time: now,
            sent_authorization,
            is_of_an_earlier_session: false,
        };
        let entry_size = entry
            .data_size
            .checked_add(entry.serialized_request_headers_size)
            .and_then(|entry_size| entry_size.checked_add(entry.serialized_response_headers_size))
            .filter(|&entry_size| entry_size <= self.maximum_disk_cache_entry_size())
            .ok_or(Error::Message("Cache entry size exceeds allowed maximum"))?;

        let remove_entry = Rc::clone(&self.statements.remove_entry);
        remove_entry.execute(&[Value::Blob(&cache_key.bytes), Value::Blob(&vary_key.bytes)], |row| {
            let removed_size = row.integer(0);
            self.adjust_total_estimated_size(removed_size.saturating_neg());
        })?;

        // NB: This reads the entries of the cache key, if they were not read yet, now that the row is gone.
        self.entries_for_cache_key(cache_key);

        if let Err(error) = self.statements.insert_entry.execute(
            &[
                Value::Blob(&cache_key.bytes),
                Value::Blob(&vary_key.bytes),
                Value::Text(&entry.url),
                Value::Blob(&serialized_request_headers),
                Value::Blob(&serialized_response_headers),
                Value::Integer(entry.data_size as i64),
                Value::Integer(entry.request_time.milliseconds_since_epoch()),
                Value::Integer(entry.response_time.milliseconds_since_epoch()),
                Value::Integer(entry.last_access_time.milliseconds_since_epoch()),
                Value::Integer(i64::from(entry.sent_authorization)),
            ],
            |_| {},
        ) {
            // The row of the entry this one replaces is gone already, so the index no longer holds that entry either.
            self.delete_entry(cache_key, vary_key);
            return Err(error);
        }

        let entries = self.entries_for_cache_key(cache_key);
        match entries
            .iter_mut()
            .find(|existing_entry| existing_entry.vary_key == *vary_key)
        {
            Some(existing_entry) => *existing_entry = entry,
            None => entries.push(entry),
        }

        self.adjust_total_estimated_size(entry_size as i64);

        Ok(())
    }

    pub fn remove_entry(&mut self, cache_key: &CacheDigest, vary_key: &CacheDigest) {
        let remove_entry = Rc::clone(&self.statements.remove_entry);
        // NB: An entry whose row could not be removed is no longer in the index all the same.
        let _ = remove_entry.execute(&[Value::Blob(&cache_key.bytes), Value::Blob(&vary_key.bytes)], |row| {
            let removed_size = row.integer(0);
            self.adjust_total_estimated_size(removed_size.saturating_neg());
        });

        self.delete_entry(cache_key, vary_key);
    }

    pub fn remove_entries_exceeding_cache_limit(&mut self, on_entry_removed: OnEntryRemoved<'_>) {
        if self.total_estimated_size <= self.limits.maximum_disk_cache_size {
            return;
        }

        let statement = Rc::clone(&self.statements.remove_entries_exceeding_cache_limit);
        let maximum_disk_cache_size = self.limits.maximum_disk_cache_size;
        let _ = self.remove_entries_with_statement(&statement, maximum_disk_cache_size, on_entry_removed);
    }

    pub fn remove_variants_exceeding_limit(
        &mut self,
        cache_key: &CacheDigest,
        vary_key_to_keep: &CacheDigest,
        on_entry_removed: OnEntryRemoved<'_>,
    ) {
        loop {
            let entries = self.entries_for_cache_key(cache_key);
            if entries.len() <= MAXIMUM_CACHE_ENTRY_VARIANT_COUNT {
                break;
            }

            let Some(least_recently_accessed_entry) = entries
                .iter()
                .filter(|entry| entry.vary_key != *vary_key_to_keep)
                .min_by_key(|entry| entry.last_access_time)
            else {
                break;
            };

            let vary_key = least_recently_accessed_entry.vary_key;
            self.remove_entry(cache_key, &vary_key);

            on_entry_removed(cache_key, &vary_key);
        }
    }

    pub fn remove_entries_accessed_since(
        &mut self,
        since: UnixDateTime,
        mut remove_file: impl FnMut(&CacheDigest, &CacheDigest) -> Result<(), Error>,
    ) -> Result<(), Error> {
        // Keep the index rows until the files have been removed. Otherwise a file we couldn't
        // delete would be invisible to the next attempt to clear the cache.
        let all = since == UnixDateTime::earliest();
        let cutoff = if all {
            i64::MIN
        } else {
            since.milliseconds_since_epoch()
        };
        let mut result = Ok(());
        self.statements.entries_accessed_since.execute(
            &[Value::Integer(i64::from(all)), Value::Integer(cutoff)],
            |row| {
                if let (Some(cache_key), Some(vary_key)) = removed_keys(row)
                    && let Err(error) = remove_file(&cache_key, &vary_key)
                {
                    result = Err(error);
                }
            },
        )?;
        result?;

        // Removing every entry must not depend on what their rows contain.
        if all {
            self.statements.remove_all_entries.execute(&[], |_| {})?;
            self.loaded_entries.clear();
            self.unloaded_entries_with_credentials_of_this_session.clear();
            self.total_estimated_size = 0;
            if let Some(on_total_estimated_size_change) = &mut self.on_total_estimated_size_change {
                on_total_estimated_size_change();
            }
            return Ok(());
        }

        let statement = Rc::clone(&self.statements.remove_entries_accessed_since);
        self.remove_entries_with_statement(&statement, cutoff, &mut |_, _| {})
    }

    pub fn remove_entries_accessed_before(&mut self, before: UnixDateTime, on_entry_removed: OnEntryRemoved<'_>) {
        let statement = Rc::clone(&self.statements.remove_entries_accessed_before);
        let _ = self.remove_entries_with_statement(&statement, before.milliseconds_since_epoch(), on_entry_removed);
    }

    /// Runs a statement that removes entries and gives the keys and the size of each, with the value of its one
    /// placeholder. Entries that could not be removed stay, as their rows do.
    fn remove_entries_with_statement(
        &mut self,
        statement: &Statement,
        placeholder_value: i64,
        on_entry_removed: OnEntryRemoved<'_>,
    ) -> Result<(), Error> {
        statement.execute(&[Value::Integer(placeholder_value)], |row| {
            let removed_size = row.integer(2);
            self.adjust_total_estimated_size(removed_size.saturating_neg());
            let (Some(cache_key), Some(vary_key)) = removed_keys(row) else {
                return;
            };
            self.delete_entry(&cache_key, &vary_key);

            on_entry_removed(&cache_key, &vary_key);
        })
    }

    pub fn remove_entries_for_cache_key(&mut self, cache_key: &CacheDigest, on_entry_removed: OnEntryRemoved<'_>) {
        let vary_keys: Vec<CacheDigest> = self
            .entries_for_cache_key(cache_key)
            .iter()
            .map(|entry| entry.vary_key)
            .collect();

        for vary_key in &vary_keys {
            self.remove_entry(cache_key, vary_key);

            on_entry_removed(cache_key, vary_key);
        }
    }

    pub fn remove_entries_selected_by(
        &mut self,
        cache_key: &CacheDigest,
        request_headers: &HeaderList,
        on_entry_removed: OnEntryRemoved<'_>,
    ) {
        let vary_keys: Vec<CacheDigest> = self
            .entries_for_cache_key(cache_key)
            .iter()
            .filter(|entry| create_vary_key(request_headers, &entry.response_headers) == Some(entry.vary_key))
            .map(|entry| entry.vary_key)
            .collect();

        for vary_key in &vary_keys {
            self.remove_entry(cache_key, vary_key);

            on_entry_removed(cache_key, vary_key);
        }
    }

    pub fn update_response_headers(
        &mut self,
        cache_key: &CacheDigest,
        vary_key: &CacheDigest,
        response_headers: &HeaderList,
        request_time: UnixDateTime,
        response_time: UnixDateTime,
        request_sent_authorization: bool,
    ) -> Result<(), Error> {
        let maximum_disk_cache_entry_size = self.maximum_disk_cache_entry_size();

        let Some(entry) = self.get_entry(cache_key, vary_key) else {
            return Ok(());
        };

        let serialized_response_headers = serialize_headers(response_headers);
        let serialized_response_headers_size = serialized_response_headers.len() as u64;

        entry
            .data_size
            .checked_add(entry.serialized_request_headers_size)
            .and_then(|entry_size| entry_size.checked_add(serialized_response_headers_size))
            .filter(|&entry_size| entry_size <= maximum_disk_cache_entry_size)
            .ok_or(Error::Message("Cache entry size exceeds allowed maximum"))?;

        let now = UnixDateTime::now();
        let previous_serialized_response_headers_size = entry.serialized_response_headers_size;
        let sent_authorization = entry.sent_authorization || request_sent_authorization;

        self.statements.update_response_headers.execute(
            &[
                Value::Blob(&serialized_response_headers),
                Value::Integer(request_time.milliseconds_since_epoch()),
                Value::Integer(response_time.milliseconds_since_epoch()),
                Value::Integer(now.milliseconds_since_epoch()),
                Value::Integer(i64::from(sent_authorization)),
                Value::Blob(&cache_key.bytes),
                Value::Blob(&vary_key.bytes),
            ],
            |_| {},
        )?;

        self.adjust_total_estimated_size(-(previous_serialized_response_headers_size as i64));
        self.adjust_total_estimated_size(serialized_response_headers_size as i64);

        if let Some(entry) = self.get_entry(cache_key, vary_key) {
            entry.response_headers = response_headers.clone();
            entry.serialized_response_headers_size = serialized_response_headers_size;
            entry.request_time = request_time;
            entry.response_time = response_time;
            entry.last_access_time = now;
            entry.sent_authorization = sent_authorization;
            entry.is_of_an_earlier_session = false;
        }
        Ok(())
    }

    pub fn update_last_access_time(&mut self, cache_key: &CacheDigest, vary_key: &CacheDigest) {
        if self.get_entry(cache_key, vary_key).is_none() {
            return;
        }

        let now = UnixDateTime::now();

        if self
            .statements
            .update_last_access_time
            .execute(
                &[
                    Value::Integer(now.milliseconds_since_epoch()),
                    Value::Blob(&cache_key.bytes),
                    Value::Blob(&vary_key.bytes),
                ],
                |_| {},
            )
            .is_err()
        {
            return;
        }

        if let Some(entry) = self.get_entry(cache_key, vary_key) {
            entry.last_access_time = now;
        }
    }

    pub fn find_entry(&mut self, cache_key: &CacheDigest, request_headers: &HeaderList) -> Option<&Entry> {
        let entries = self.entries_for_cache_key(cache_key);
        let mut selected_entry: Option<&Entry> = None;

        for entry in entries.iter() {
            if create_vary_key(request_headers, &entry.response_headers) != Some(entry.vary_key) {
                continue;
            }

            // https://httpwg.org/specs/rfc9111.html#caching.negotiated.responses
            // If multiple stored responses match, the cache will need to choose one to use. [...] If such a mechanism
            // is not available, or leads to equally preferred responses, the most recent response (as determined by
            // the Date header field) is chosen, as per Section 4.
            //
            // NB: Receipt time is available for every stored response.
            if selected_entry.is_none_or(|selected_entry| entry.response_time > selected_entry.response_time) {
                selected_entry = Some(entry);
            }
        }

        selected_entry
    }

    pub fn has_entry(&mut self, cache_key: &CacheDigest, vary_key: &CacheDigest) -> bool {
        self.get_entry(cache_key, vary_key).is_some()
    }

    fn entries_for_cache_key(&mut self, cache_key: &CacheDigest) -> &mut Vec<Entry> {
        self.last_use += 1;
        if !self.loaded_entries.contains_key(cache_key) && self.loaded_entries.len() >= MAXIMUM_LOADED_CACHE_KEY_COUNT {
            self.unload_least_recently_used_entries();
        }

        let select_entries = &self.statements.select_entries;
        let entries_of_this_session = &self.unloaded_entries_with_credentials_of_this_session;

        let loaded = self.loaded_entries.entry(*cache_key).or_insert_with(|| {
            let mut entries = Vec::new();

            let result = select_entries.execute(&[Value::Blob(&cache_key.bytes)], |row| {
                let vary_key = decode_cache_key_from_database(&row.blob(0));
                let url = row.text(1);
                let request_headers = row.blob(2);
                let response_headers = row.blob(3);
                let data_size = row.integer(4);
                let request_time = UnixDateTime::from_milliseconds_since_epoch(row.integer(5));
                let response_time = UnixDateTime::from_milliseconds_since_epoch(row.integer(6));
                let last_access_time = UnixDateTime::from_milliseconds_since_epoch(row.integer(7));
                let sent_authorization = row.integer(8) != 0;

                let (Some(vary_key), Ok(data_size)) = (vary_key, u64::try_from(data_size)) else {
                    return;
                };

                // An entry of an older version that could not be removed is not used.
                let deserialized_request_headers = deserialize_headers(&request_headers);
                if deserialized_request_headers.contains(b"Authorization") {
                    return;
                }

                let is_of_an_earlier_session = !entries_of_this_session.contains(&(*cache_key, vary_key));

                entries.push(Entry {
                    vary_key,
                    url,
                    request_headers: deserialized_request_headers,
                    response_headers: deserialize_headers(&response_headers),
                    data_size,
                    serialized_request_headers_size: request_headers.len() as u64,
                    serialized_response_headers_size: response_headers.len() as u64,
                    request_time,
                    response_time,
                    last_access_time,
                    sent_authorization,
                    is_of_an_earlier_session,
                });
            });
            // Entries that can't be read are missed, rather than served partly read.
            if result.is_err() {
                entries.clear();
            }

            LoadedEntries { entries, last_use: 0 }
        });
        loaded.last_use = self.last_use;
        &mut loaded.entries
    }

    /// Unloads the half of the loaded cache keys that were not used for the longest time.
    fn unload_least_recently_used_entries(&mut self) {
        let mut uses: Vec<u64> = self.loaded_entries.values().map(|loaded| loaded.last_use).collect();
        let middle = uses.len() / 2;
        let (_, &mut first_use_to_keep, _) = uses.select_nth_unstable(middle);

        let entries_of_this_session = &mut self.unloaded_entries_with_credentials_of_this_session;
        self.loaded_entries.retain(|cache_key, loaded| {
            if loaded.last_use >= first_use_to_keep {
                return true;
            }
            for entry in &loaded.entries {
                if entry.sent_authorization && !entry.is_of_an_earlier_session {
                    entries_of_this_session.insert((*cache_key, entry.vary_key));
                }
            }
            false
        });
    }

    #[cfg(test)]
    pub(super) fn loaded_cache_key_count(&self) -> usize {
        self.loaded_entries.len()
    }

    fn get_entry(&mut self, cache_key: &CacheDigest, vary_key: &CacheDigest) -> Option<&mut Entry> {
        self.entries_for_cache_key(cache_key)
            .iter_mut()
            .find(|entry| entry.vary_key == *vary_key)
    }

    fn adjust_total_estimated_size(&mut self, delta: i64) {
        self.total_estimated_size = match self.total_estimated_size.checked_add(delta) {
            Some(total) => total.max(0),
            None if delta > 0 => i64::MAX,
            None => 0,
        };

        if let Some(on_total_estimated_size_change) = &mut self.on_total_estimated_size_change {
            on_total_estimated_size_change();
        }
    }

    fn delete_entry(&mut self, cache_key: &CacheDigest, vary_key: &CacheDigest) {
        self.unloaded_entries_with_credentials_of_this_session
            .remove(&(*cache_key, *vary_key));

        let Some(LoadedEntries { entries, .. }) = self.loaded_entries.get_mut(cache_key) else {
            return;
        };

        if let Some(index) = entries.iter().position(|entry| entry.vary_key == *vary_key) {
            entries.remove(index);
        }

        if entries.is_empty() {
            self.loaded_entries.remove(cache_key);
        }
    }

    pub fn estimate_cache_size_accessed_since(&mut self, since: UnixDateTime) -> CacheSizes {
        let mut sizes = CacheSizes::default();
        let statement = &self.statements.estimate_cache_size_accessed_since;

        // NB: A size that cannot be worked out is reported as nothing.
        let _ = statement.execute(&[Value::Integer(since.milliseconds_since_epoch())], |row| {
            sizes.since_requested_time = row.integer(0) as u64;
        });

        let _ = statement.execute(
            &[Value::Integer(UnixDateTime::earliest().milliseconds_since_epoch())],
            |row| sizes.total = row.integer(0) as u64,
        );

        sizes
    }

    pub fn access_profile(&mut self, granularity: Duration) -> Vec<CacheAccessBucket> {
        let mut buckets = Vec::new();

        // NB: A profile that cannot be read in full is reported as far as it was read.
        let _ = self.statements.select_access_profile.execute(
            &[Value::Integer(granularity.to_milliseconds().max(1))],
            |row| {
                buckets.push(CacheAccessBucket {
                    last_access_time: UnixDateTime::from_milliseconds_since_epoch(row.integer(0)),
                    size: row.integer(1).max(0) as u64,
                });
            },
        );

        buckets
    }

    pub fn total_estimated_size(&self) -> u64 {
        self.total_estimated_size as u64
    }

    pub fn set_maximum_disk_cache_size(&mut self, maximum_disk_cache_size: u64) {
        let new_maximum_disk_cache_size =
            compute_maximum_disk_cache_size(self.limits.free_disk_space, maximum_disk_cache_size);
        if new_maximum_disk_cache_size == self.limits.maximum_disk_cache_size {
            return;
        }

        self.limits.maximum_disk_cache_size = new_maximum_disk_cache_size;
        self.limits.maximum_disk_cache_entry_size = compute_maximum_disk_cache_entry_size(new_maximum_disk_cache_size);
    }

    pub fn maximum_disk_cache_entry_size(&self) -> u64 {
        self.limits.maximum_disk_cache_entry_size as u64
    }
}

/// The cache key and the vary key that the first two columns of a row hold, each of which is nothing if it is not as
/// long as a key is.
fn removed_keys(row: &Row<'_>) -> (Option<CacheDigest>, Option<CacheDigest>) {
    (
        decode_cache_key_from_database(&row.blob(0)),
        decode_cache_key_from_database(&row.blob(1)),
    )
}
