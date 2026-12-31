/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::{Cell, RefCell};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use super::*;
use crate::cache::{
    MAXIMUM_CACHE_ENTRY_VARIANT_COUNT, TEST_CACHE_ENABLED_HEADER, TEST_CACHE_REQUEST_TIME_OFFSET, create_vary_key,
};
use crate::header::Header;

/// A directory for a test to keep files in, which goes away with the test.
struct TemporaryDirectory {
    path: PathBuf,
}

impl TemporaryDirectory {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("libhttp-disk-cache-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TemporaryDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn headers(headers: &[(&str, &str)]) -> HeaderList {
    headers
        .iter()
        .map(|(name, value)| Header::new(*name, *value))
        .collect::<Vec<_>>()
        .into()
}

mod cache_index {
    use super::*;
    use crate::disk_cache::index::MAXIMUM_LOADED_CACHE_KEY_COUNT;

    struct CacheIndexTestState {
        database: Database,
        index: CacheIndex,
        cache_directory: TemporaryDirectory,
    }

    impl CacheIndexTestState {
        fn reloaded_index(&self) -> CacheIndex {
            CacheIndex::create(&self.database, &self.cache_directory.path).unwrap()
        }
    }

    fn create_cache_index(name: &str) -> CacheIndexTestState {
        let cache_directory = TemporaryDirectory::new(name);
        let database = Database::create_memory_backed().unwrap();
        assert_eq!(
            CacheIndex::migrate_schema(&database, MigrationMode::Apply).unwrap(),
            MigrationOutcome::Success
        );
        let index = CacheIndex::create(&database, &cache_directory.path).unwrap();
        CacheIndexTestState {
            database,
            index,
            cache_directory,
        }
    }

    fn key(value: u8) -> CacheDigest {
        let mut digest = CacheDigest::default();
        digest.bytes[31] = value;
        digest
    }

    fn key_literal(value: u8) -> String {
        let hex: String = key(value).bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        format!("x'{hex}'")
    }

    const NO_VARY_KEY: CacheDigest = CacheDigest { bytes: [0; 32] };

    #[test]
    fn create_entry_replaces_loaded_entry() {
        let mut state = create_cache_index("create_entry_replaces_loaded_entry");

        let request_headers = HeaderList::new();
        let response_headers_v1 = headers(&[("Cache-Control", "max-age=60"), ("ETag", "v1")]);
        let response_headers_v2 = headers(&[("Cache-Control", "max-age=60"), ("ETag", "v2")]);

        let cache_key = key(1);
        let vary_key = create_vary_key(&request_headers, &response_headers_v1).unwrap();
        let now = UnixDateTime::now();

        state
            .index
            .create_entry(
                &cache_key,
                &vary_key,
                "https://example.com",
                &request_headers,
                &response_headers_v1,
                10,
                now,
                now,
                false,
            )
            .unwrap();

        let entry = state.index.find_entry(&cache_key, &request_headers).unwrap();
        assert_eq!(entry.data_size, 10);
        assert_eq!(entry.response_headers.get(b"ETag"), Some(b"v1".to_vec()));

        state
            .index
            .create_entry(
                &cache_key,
                &vary_key,
                "https://example.com",
                &request_headers,
                &response_headers_v2,
                20,
                now,
                now,
                false,
            )
            .unwrap();

        let entry = state.index.find_entry(&cache_key, &request_headers).unwrap();
        assert_eq!(entry.data_size, 20);
        assert_eq!(entry.response_headers.get(b"ETag"), Some(b"v2".to_vec()));
    }

    fn create_entry_of_size(
        index: &mut CacheIndex,
        cache_key: u8,
        url: &str,
        request_headers: &HeaderList,
        response_headers: &HeaderList,
        data_size: u64,
    ) -> Result<(), Error> {
        let now = UnixDateTime::now();
        index.create_entry(
            &key(cache_key),
            &NO_VARY_KEY,
            url,
            request_headers,
            response_headers,
            data_size,
            now,
            now,
            false,
        )
    }

    #[test]
    fn entries_that_are_no_longer_loaded_are_found_as_they_were() {
        let mut state = create_cache_index("entries_that_are_no_longer_loaded_are_found_as_they_were");
        let headers = headers(&[("Cache-Control", "max-age=60"), ("ETag", "v1")]);
        let request_headers = HeaderList::new();
        let numbered_key = |number: usize| {
            let mut digest = CacheDigest::default();
            digest.bytes[..8].copy_from_slice(&number.to_le_bytes());
            digest
        };
        let count = 3 * MAXIMUM_LOADED_CACHE_KEY_COUNT;
        let now = UnixDateTime::now();
        for number in 0..count {
            let sent_stored_authorization = number % 2 == 0;
            state
                .index
                .create_entry(
                    &numbered_key(number),
                    &NO_VARY_KEY,
                    &format!("https://example.com/{number}"),
                    &request_headers,
                    &headers,
                    10,
                    now,
                    now,
                    sent_stored_authorization,
                )
                .unwrap();
            assert!(state.index.loaded_cache_key_count() <= MAXIMUM_LOADED_CACHE_KEY_COUNT);
        }

        for number in 0..count {
            let entry = state.index.find_entry(&numbered_key(number), &request_headers).unwrap();
            assert_eq!(entry.url, format!("https://example.com/{number}"));
            assert_eq!(entry.response_headers.get(b"ETag"), Some(b"v1".to_vec()));
            assert_eq!(entry.sent_authorization, number % 2 == 0);
            if entry.sent_authorization {
                assert!(!entry.is_of_an_earlier_session);
            }
        }

        // Asking for entries that are not there does not make the index grow either.
        for number in count..2 * count {
            assert!(
                state
                    .index
                    .find_entry(&numbered_key(number), &request_headers)
                    .is_none()
            );
        }
        assert!(state.index.loaded_cache_key_count() <= MAXIMUM_LOADED_CACHE_KEY_COUNT);

        // Another session finds the same entries, as those of an earlier one.
        let mut reloaded_index = state.reloaded_index();
        let entry = reloaded_index.find_entry(&numbered_key(0), &request_headers).unwrap();
        assert!(entry.is_of_an_earlier_session);
    }

    #[test]
    fn remove_entries_exceeding_cache_limit_is_noop_when_under_limit() {
        let mut state = create_cache_index("remove_entries_exceeding_cache_limit_is_noop_when_under_limit");

        let request_headers = HeaderList::new();
        let response_headers = HeaderList::new();
        assert_eq!(create_vary_key(&request_headers, &response_headers), Some(NO_VARY_KEY));

        state.index.set_maximum_disk_cache_size(80);

        for cache_key in 1..=5 {
            create_entry_of_size(
                &mut state.index,
                cache_key,
                "https://example.com",
                &request_headers,
                &response_headers,
                10,
            )
            .unwrap();
        }

        let mut removed_entries = Vec::new();
        state
            .index
            .remove_entries_exceeding_cache_limit(&mut |removed_cache_key, _| {
                removed_entries.push(removed_cache_key.bytes[31]);
            });

        assert_eq!(removed_entries.len(), 0);
        assert_eq!(
            state
                .index
                .estimate_cache_size_accessed_since(UnixDateTime::earliest())
                .total,
            50
        );
    }

    #[test]
    fn remove_entries_exceeding_cache_limit_keeps_what_fits_among_entries_accessed_together() {
        let mut state =
            create_cache_index("remove_entries_exceeding_cache_limit_keeps_what_fits_among_entries_accessed_together");

        let headers = HeaderList::new();

        // NB: These are created fast enough to usually have the same access time, which is in milliseconds.
        for cache_key in 1..=3 {
            create_entry_of_size(
                &mut state.index,
                cache_key,
                "https://example.com",
                &headers,
                &headers,
                30,
            )
            .unwrap();
        }
        state.index.set_maximum_disk_cache_size(80);

        let mut removed_entry_count = 0;
        state
            .index
            .remove_entries_exceeding_cache_limit(&mut |_, _| removed_entry_count += 1);

        assert_eq!(removed_entry_count, 1);
    }

    #[test]
    fn remove_entries_exceeding_cache_limit_tolerates_replaced_unloaded_entries() {
        let mut state = create_cache_index("remove_entries_exceeding_cache_limit_tolerates_replaced_unloaded_entries");

        let request_headers = HeaderList::new();
        let response_headers = HeaderList::new();

        state.index.set_maximum_disk_cache_size(80);

        for cache_key in 1..=8 {
            create_entry_of_size(
                &mut state.index,
                cache_key,
                "https://example.com",
                &request_headers,
                &response_headers,
                10,
            )
            .unwrap();
        }

        let mut reloaded_index = state.reloaded_index();
        create_entry_of_size(
            &mut reloaded_index,
            1,
            "https://example.com",
            &request_headers,
            &response_headers,
            10,
        )
        .unwrap();

        let mut removed_entries = Vec::new();
        reloaded_index.remove_entries_exceeding_cache_limit(&mut |removed_cache_key, _| {
            removed_entries.push(removed_cache_key.bytes[31]);
        });

        assert_eq!(removed_entries.len(), 0);
        assert_eq!(
            reloaded_index
                .estimate_cache_size_accessed_since(UnixDateTime::earliest())
                .total,
            80
        );
    }

    #[test]
    fn newer_cache_index_schema_reports_database_too_new() {
        let database = Database::create_memory_backed().unwrap();

        database
            .execute_raw("CREATE TABLE SchemaVersions (store TEXT PRIMARY KEY, version INTEGER NOT NULL);")
            .unwrap();
        database
            .execute_raw("INSERT INTO SchemaVersions (store, version) VALUES ('CacheIndex', 99);")
            .unwrap();

        assert_eq!(
            CacheIndex::migrate_schema(&database, MigrationMode::Apply).unwrap(),
            MigrationOutcome::DatabaseTooNew
        );
        assert_eq!(
            CacheIndex::migrate_schema(&database, MigrationMode::CheckOnly).unwrap(),
            MigrationOutcome::DatabaseTooNew
        );
    }

    #[test]
    fn negative_stored_sizes_are_skipped_as_corrupt() {
        let mut state = create_cache_index("negative_stored_sizes_are_skipped_as_corrupt");

        let request_headers = HeaderList::new();
        let response_headers = headers(&[("Cache-Control", "max-age=60")]);

        create_entry_of_size(
            &mut state.index,
            1,
            "https://example.com",
            &request_headers,
            &response_headers,
            10,
        )
        .unwrap();
        state
            .database
            .execute_raw("UPDATE CacheIndex SET data_size = -5;")
            .unwrap();

        let mut reloaded_index = state.reloaded_index();
        assert!(reloaded_index.find_entry(&key(1), &request_headers).is_none());
    }

    #[test]
    fn keys_of_the_wrong_length_are_skipped_after_startup() {
        let mut state = create_cache_index("keys_of_the_wrong_length_are_skipped_after_startup");

        state
            .database
            .execute_raw(&format!(
                "INSERT INTO CacheIndex VALUES ({}, x'00', 'https://example.com', x'', x'', 10, 0, 0, 0, 0);",
                key_literal(1)
            ))
            .unwrap();
        state
            .database
            .execute_raw(
                "INSERT INTO CacheIndex VALUES (x'01', x'00', 'https://example.com', x'', x'', 10, 0, 0, 0, 0);",
            )
            .unwrap();

        assert!(state.index.find_entry(&key(1), &HeaderList::new()).is_none());

        let mut removed_count = 0;
        state
            .index
            .remove_entries_accessed_before(UnixDateTime::from_milliseconds_since_epoch(1), &mut |_, _| {
                removed_count += 1;
            });
        assert_eq!(removed_count, 0);
        assert_eq!(
            state
                .index
                .estimate_cache_size_accessed_since(UnixDateTime::earliest())
                .total,
            0
        );
    }

    // SQLite stores the root page of each b-tree in sqlite_schema. CacheIndex's table and primary-key index use
    // separate b-trees with different page layouts. Point the table's rootpage at the index's b-tree, then reload the
    // schema with writable_schema = RESET. Statements still prepare, but every statement that reads or writes the
    // table reports SQLITE_CORRUPT.
    fn corrupt_cache_index_table(database: &Database) -> Result<(), Error> {
        database.execute_raw(
            r"
            PRAGMA writable_schema = ON;
            UPDATE sqlite_schema
            SET rootpage = (SELECT rootpage FROM sqlite_schema WHERE type = 'index' AND tbl_name = 'CacheIndex')
            WHERE name = 'CacheIndex';
            PRAGMA writable_schema = RESET;
            ",
        )
    }

    #[test]
    fn creation_tolerates_failed_cleanup_and_size_queries() {
        let cache_directory = TemporaryDirectory::new("creation_tolerates_failed_cleanup_and_size_queries");
        let database = Database::create_memory_backed().unwrap();
        CacheIndex::migrate_schema(&database, MigrationMode::Apply).unwrap();
        corrupt_cache_index_table(&database).unwrap();

        assert!(CacheIndex::create(&database, &cache_directory.path).is_ok());
    }

    #[test]
    fn failed_statements_after_creation_do_not_abort() {
        let mut state = create_cache_index("failed_statements_after_creation_do_not_abort");

        let request_headers = HeaderList::new();
        let response_headers = headers(&[("Cache-Control", "max-age=60")]);
        assert_eq!(create_vary_key(&request_headers, &response_headers), Some(NO_VARY_KEY));

        create_entry_of_size(
            &mut state.index,
            1,
            "https://example.com/1",
            &request_headers,
            &response_headers,
            10,
        )
        .unwrap();
        corrupt_cache_index_table(&state.database).unwrap();

        // Writes report that they failed.
        assert!(
            create_entry_of_size(
                &mut state.index,
                2,
                "https://example.com/2",
                &request_headers,
                &response_headers,
                10
            )
            .is_err()
        );
        assert!(
            state
                .index
                .update_response_headers(
                    &key(1),
                    &NO_VARY_KEY,
                    &response_headers,
                    UnixDateTime::now(),
                    UnixDateTime::now(),
                    false
                )
                .is_err()
        );
        state.index.update_last_access_time(&key(1), &NO_VARY_KEY);

        // Entries that can't be read are missed.
        assert!(state.index.find_entry(&key(3), &request_headers).is_none());

        // Entries that can't be removed stay, as their rows do.
        state
            .index
            .remove_entries_accessed_before(UnixDateTime::now(), &mut |_, _| {});
        assert!(
            state
                .index
                .remove_entries_accessed_since(UnixDateTime::earliest(), |_, _| Ok(()))
                .is_err()
        );
        assert!(state.index.find_entry(&key(1), &request_headers).is_some());

        state.index.remove_entry(&key(1), &NO_VARY_KEY);
        assert!(state.index.find_entry(&key(1), &request_headers).is_none());
    }

    #[test]
    fn a_failed_cache_index_deletion_can_be_retried() {
        let mut state = create_cache_index("a_failed_cache_index_deletion_can_be_retried");
        let request_headers = HeaderList::new();
        let response_headers = headers(&[("Cache-Control", "max-age=60")]);
        create_entry_of_size(
            &mut state.index,
            1,
            "https://example.com/",
            &request_headers,
            &response_headers,
            10,
        )
        .unwrap();
        state.database.execute_raw("PRAGMA query_only=ON;").unwrap();
        for since in [UnixDateTime::earliest(), UnixDateTime::from_milliseconds_since_epoch(0)] {
            assert!(state.index.remove_entries_accessed_since(since, |_, _| Ok(())).is_err());
            assert!(state.index.find_entry(&key(1), &request_headers).is_some());
        }
        state.database.execute_raw("PRAGMA query_only=OFF;").unwrap();
        state
            .index
            .remove_entries_accessed_since(UnixDateTime::earliest(), |_, _| Ok(()))
            .unwrap();
        assert!(state.index.find_entry(&key(1), &request_headers).is_none());
    }

    #[test]
    fn reading_after_the_clock_moves_back_does_not_hide_a_failed_removal() {
        for revalidate in [false, true] {
            let mut state = create_cache_index("reading_after_the_clock_moves_back_does_not_hide_a_failed_removal");
            let request = HeaderList::new();
            let response = headers(&[("Cache-Control", "max-age=60")]);
            create_entry_of_size(&mut state.index, 1, "https://example.com/", &request, &response, 10).unwrap();

            let cutoff = UnixDateTime::now().milliseconds_since_epoch() + 60_000;
            state
                .database
                .execute_raw(&format!("UPDATE CacheIndex SET last_access_time = {cutoff};"))
                .unwrap();
            let mut index = state.reloaded_index();
            let since = UnixDateTime::from_milliseconds_since_epoch(cutoff);
            assert!(
                index
                    .remove_entries_accessed_since(since, |_, _| Err(Error::Message("blocked")))
                    .is_err()
            );

            if revalidate {
                let now = UnixDateTime::now();
                index
                    .update_response_headers(&key(1), &NO_VARY_KEY, &response, now, now, false)
                    .unwrap();
            } else {
                index.update_last_access_time(&key(1), &NO_VARY_KEY);
            }

            let mut removed = Vec::new();
            index
                .remove_entries_accessed_since(since, |key, _| {
                    removed.push(*key);
                    Ok(())
                })
                .unwrap();
            assert_eq!(removed, [key(1)]);
            assert!(index.find_entry(&key(1), &request).is_none());
        }
    }

    #[test]
    fn retrying_a_clear_respects_the_replacement_time() {
        let mut state = create_cache_index("retrying_a_clear_respects_the_replacement_time");
        let request_headers = HeaderList::new();
        let response_headers = headers(&[("Cache-Control", "max-age=60")]);
        let store = |index: &mut CacheIndex| {
            create_entry_of_size(
                index,
                1,
                "https://example.com/",
                &request_headers,
                &response_headers,
                10,
            )
            .unwrap();
        };
        store(&mut state.index);
        let since = UnixDateTime::from_milliseconds_since_epoch(1000);
        assert!(
            state
                .index
                .remove_entries_accessed_since(since, |_, _| Err(Error::Message("blocked")))
                .is_err()
        );

        // Invalidation cannot unlink the body yet. Keep its keys for the next clear
        // without counting the invalidated entry towards the cache limit.
        let path = path_for_cache_entry(&state.cache_directory.path, &key(1), &NO_VARY_KEY);
        std::fs::create_dir(&path).unwrap();
        state.index.remove_entry(&key(1), &NO_VARY_KEY);
        assert_eq!(state.index.total_estimated_size(), 0);
        std::fs::remove_dir(path).unwrap();

        // The clock moved back and a new response now owns the same path.
        store(&mut state.index);
        assert_eq!(
            state.index.total_estimated_size(),
            state
                .index
                .estimate_cache_size_accessed_since(UnixDateTime::earliest())
                .total
        );
        state
            .database
            .execute_raw("UPDATE CacheIndex SET last_access_time = 500;")
            .unwrap();
        state
            .index
            .remove_entries_accessed_since(since, |_, _| panic!("removed replacement"))
            .unwrap();
        assert!(state.index.find_entry(&key(1), &request_headers).is_some());
    }

    #[test]
    fn variants_per_cache_key_are_limited() {
        let mut state = create_cache_index("variants_per_cache_key_are_limited");

        let response_headers = headers(&[("Cache-Control", "max-age=60"), ("Vary", "X-Variant")]);
        let now = UnixDateTime::now();

        let request_headers_for_variant = |variant: usize| headers(&[("X-Variant", &variant.to_string())]);

        let variant_count = MAXIMUM_CACHE_ENTRY_VARIANT_COUNT + 4;
        for variant in 0..variant_count {
            let request_headers = request_headers_for_variant(variant);
            let vary_key = create_vary_key(&request_headers, &response_headers).unwrap();
            state
                .index
                .create_entry(
                    &key(1),
                    &vary_key,
                    "https://example.com",
                    &request_headers,
                    &response_headers,
                    10,
                    now,
                    now,
                    false,
                )
                .unwrap();
        }

        // Variants persisted by an earlier index count too.
        let mut reloaded_index = state.reloaded_index();

        let newest_request_headers = request_headers_for_variant(variant_count);
        let newest_vary_key = create_vary_key(&newest_request_headers, &response_headers).unwrap();
        reloaded_index
            .create_entry(
                &key(1),
                &newest_vary_key,
                "https://example.com",
                &newest_request_headers,
                &response_headers,
                10,
                now,
                now,
                false,
            )
            .unwrap();

        let mut removed_count = 0;
        reloaded_index.remove_variants_exceeding_limit(&key(1), &newest_vary_key, &mut |_, _| removed_count += 1);

        assert_eq!(removed_count, variant_count + 1 - MAXIMUM_CACHE_ENTRY_VARIANT_COUNT);
        assert!(reloaded_index.find_entry(&key(1), &newest_request_headers).is_some());

        let remaining_count = (0..=variant_count)
            .filter(|&variant| {
                reloaded_index
                    .find_entry(&key(1), &request_headers_for_variant(variant))
                    .is_some()
            })
            .count();
        assert_eq!(remaining_count, MAXIMUM_CACHE_ENTRY_VARIANT_COUNT);
    }

    #[test]
    fn most_recent_matching_variant_is_selected() {
        let mut state = create_cache_index("most_recent_matching_variant_is_selected");

        let request_headers = headers(&[("Accept", "text/html"), ("X-Variant", "a")]);
        let newer_response_headers = headers(&[("Cache-Control", "max-age=60"), ("Vary", "Accept"), ("ETag", "newer")]);
        let older_response_headers = headers(&[
            ("Cache-Control", "max-age=60"),
            ("Vary", "Accept, X-Variant"),
            ("ETag", "older"),
        ]);
        let now = UnixDateTime::now();
        let earlier = now + Duration::from_seconds(-10);

        state
            .index
            .create_entry(
                &key(1),
                &create_vary_key(&request_headers, &older_response_headers).unwrap(),
                "https://example.com",
                &request_headers,
                &older_response_headers,
                10,
                earlier,
                earlier,
                false,
            )
            .unwrap();
        state
            .index
            .create_entry(
                &key(1),
                &create_vary_key(&request_headers, &newer_response_headers).unwrap(),
                "https://example.com",
                &request_headers,
                &newer_response_headers,
                10,
                now,
                now,
                false,
            )
            .unwrap();

        let entry = state.index.find_entry(&key(1), &request_headers).unwrap();
        assert_eq!(entry.response_headers.get(b"ETag"), Some(b"newer".to_vec()));
    }

    #[test]
    fn updated_response_headers_respect_entry_size_limit() {
        let mut state = create_cache_index("updated_response_headers_respect_entry_size_limit");

        let request_headers = HeaderList::new();
        let response_headers = headers(&[("ETag", "v1")]);

        state.index.set_maximum_disk_cache_size(800);
        create_entry_of_size(
            &mut state.index,
            1,
            "https://example.com",
            &request_headers,
            &response_headers,
            10,
        )
        .unwrap();

        let small_response_headers = headers(&[("ETag", "v1"), ("X-Small", "x")]);
        state
            .index
            .update_response_headers(
                &key(1),
                &NO_VARY_KEY,
                &small_response_headers,
                UnixDateTime::now(),
                UnixDateTime::now(),
                false,
            )
            .unwrap();

        let large_response_headers = headers(&[("ETag", "v1"), ("X-Large", &"x".repeat(200))]);
        assert!(
            state
                .index
                .update_response_headers(
                    &key(1),
                    &NO_VARY_KEY,
                    &large_response_headers,
                    UnixDateTime::now(),
                    UnixDateTime::now(),
                    false
                )
                .is_err()
        );

        let entry = state.index.find_entry(&key(1), &request_headers).unwrap();
        assert!(!entry.response_headers.contains(b"X-Large"));
    }

    #[test]
    fn updated_response_headers_record_the_times_of_the_revalidation() {
        let mut state = create_cache_index("updated_response_headers_record_the_times_of_the_revalidation");

        let request_headers = HeaderList::new();
        let response_headers = headers(&[("ETag", "v1")]);
        let stored_at = UnixDateTime::from_seconds_since_epoch(1000);
        let revalidated_at = UnixDateTime::from_seconds_since_epoch(2000);
        let answered_at = UnixDateTime::from_seconds_since_epoch(2001);

        state
            .index
            .create_entry(
                &key(1),
                &NO_VARY_KEY,
                "https://example.com",
                &request_headers,
                &response_headers,
                10,
                stored_at,
                stored_at,
                false,
            )
            .unwrap();
        state
            .index
            .update_response_headers(
                &key(1),
                &NO_VARY_KEY,
                &response_headers,
                revalidated_at,
                answered_at,
                false,
            )
            .unwrap();

        let entry = state.index.find_entry(&key(1), &request_headers).unwrap();
        assert_eq!(entry.request_time, revalidated_at);
        assert_eq!(entry.response_time, answered_at);

        let mut reloaded_index = state.reloaded_index();
        let reloaded_entry = reloaded_index.find_entry(&key(1), &request_headers).unwrap();
        assert_eq!(reloaded_entry.request_time, revalidated_at);
        assert_eq!(reloaded_entry.response_time, answered_at);
    }

    #[test]
    fn persisted_entries_are_found_before_they_are_looked_up() {
        let mut state = create_cache_index("persisted_entries_are_found_before_they_are_looked_up");

        let request_headers = HeaderList::new();
        let response_headers = headers(&[("Cache-Control", "max-age=60")]);

        create_entry_of_size(
            &mut state.index,
            1,
            "https://example.com",
            &request_headers,
            &response_headers,
            10,
        )
        .unwrap();

        let mut reloaded_index = state.reloaded_index();
        assert!(reloaded_index.has_entry(&key(1), &NO_VARY_KEY));

        assert_eq!(
            reloaded_index
                .estimate_cache_size_accessed_since(UnixDateTime::earliest())
                .total,
            10 + 25
        );
    }

    #[test]
    fn an_index_from_before_requests_were_marked_keeps_its_entries() {
        let cache_directory = TemporaryDirectory::new("an_index_from_before_requests_were_marked_keeps_its_entries");
        let database = Database::create_memory_backed().unwrap();
        database
            .execute_raw(
                r"
                CREATE TABLE CacheIndex (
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
                CREATE TABLE SchemaVersions (store TEXT PRIMARY KEY, version INTEGER NOT NULL);
                INSERT INTO SchemaVersions (store, version) VALUES ('CacheIndex', 5);
                ",
            )
            .unwrap();
        database
            .execute_raw(&format!(
                "INSERT INTO CacheIndex VALUES ({}, {}, 'https://example.com', x'', x'', 10, 1, 1, 1);",
                key_literal(1),
                key_literal(0)
            ))
            .unwrap();

        assert_eq!(
            CacheIndex::migrate_schema(&database, MigrationMode::Apply).unwrap(),
            MigrationOutcome::Success
        );
        let mut index = CacheIndex::create(&database, &cache_directory.path).unwrap();
        let entry = index.find_entry(&key(1), &HeaderList::new()).unwrap();
        assert!(!entry.sent_authorization);
    }

    #[test]
    fn the_credentials_of_a_request_are_not_persisted() {
        let mut state = create_cache_index("the_credentials_of_a_request_are_not_persisted");

        let request_headers = headers(&[("Accept", "*/*"), ("Authorization", "Basic dXNlcjpwYXNzd29yZA==")]);
        let response_headers = headers(&[("Cache-Control", "max-age=60")]);
        create_entry_of_size(
            &mut state.index,
            1,
            "https://example.com",
            &request_headers,
            &response_headers,
            10,
        )
        .unwrap();

        let mut reloaded_index = state.reloaded_index();
        for index in [&mut state.index, &mut reloaded_index] {
            let entry = index.find_entry(&key(1), &request_headers).unwrap();
            assert!(entry.request_headers.contains(b"Accept"));
            assert!(!entry.request_headers.contains(b"Authorization"));
        }
    }

    #[test]
    fn entries_with_the_credentials_of_a_request_are_dropped_when_the_index_is_opened() {
        let mut state =
            create_cache_index("entries_with_the_credentials_of_a_request_are_dropped_when_the_index_is_opened");

        let request_headers = headers(&[("Accept", "*/*")]);
        let response_headers = headers(&[("Cache-Control", "max-age=60")]);
        let path_of_entry =
            |cache_key| path_for_cache_entry(&state.cache_directory.path, &key(cache_key), &NO_VARY_KEY);

        let stored_entries = [
            (
                1,
                "https://example.com/",
                "'Authorization:Basic dXNlcjpwYXNzd29yZA=='",
                false,
            ),
            (
                2,
                "https://example.com/",
                "'Accept:*/*' || char(10) || 'authorization:Bearer token'",
                false,
            ),
            (3, "https://user:password@example.com/", "'Accept:*/*'", false),
            (4, "https://user@example.com/path@name", "'Accept:*/*'", false),
            (5, "https://example.com/", "'X-Note:not an authorization: header'", true),
            (
                6,
                "https://example.com/@user?mail=user@example.com",
                "'Accept:*/*'",
                true,
            ),
            (7, "https://example.com/", "'Accept:*/*'", true),
        ];
        for (cache_key, url, stored_request_headers, _) in stored_entries {
            create_entry_of_size(
                &mut state.index,
                cache_key,
                url,
                &request_headers,
                &response_headers,
                10,
            )
            .unwrap();
            state
                .database
                .execute_raw(&format!(
                    "UPDATE CacheIndex SET request_headers = CAST({stored_request_headers} || char(10) AS BLOB) WHERE cache_key = {};",
                    key_literal(cache_key)
                ))
                .unwrap();
            File::create(path_of_entry(cache_key)).unwrap();
        }

        let mut reloaded_index = state.reloaded_index();
        for (cache_key, _, _, is_kept) in stored_entries {
            assert_eq!(
                reloaded_index.find_entry(&key(cache_key), &request_headers).is_some(),
                is_kept
            );
            assert_eq!(path_of_entry(cache_key).exists(), is_kept);
        }
    }

    #[test]
    fn an_entry_with_the_credentials_of_a_request_that_was_not_dropped_is_not_used() {
        let mut state =
            create_cache_index("an_entry_with_the_credentials_of_a_request_that_was_not_dropped_is_not_used");

        let request_headers = headers(&[("Accept", "*/*")]);
        let response_headers = headers(&[("Cache-Control", "max-age=60")]);
        for cache_key in [1, 2] {
            create_entry_of_size(
                &mut state.index,
                cache_key,
                "https://example.com/",
                &request_headers,
                &response_headers,
                10,
            )
            .unwrap();
        }

        // The index reads the entries of a cache key when it first looks one of them up.
        let mut reloaded_index = state.reloaded_index();
        state
            .database
            .execute_raw(&format!(
                "UPDATE CacheIndex SET request_headers = CAST('authorization:Bearer token' || char(10) AS BLOB) WHERE cache_key = {};",
                key_literal(1)
            ))
            .unwrap();

        assert!(reloaded_index.find_entry(&key(1), &request_headers).is_none());
        assert!(reloaded_index.find_entry(&key(2), &request_headers).is_some());
    }

    #[test]
    fn malformed_rows_are_dropped_when_the_index_is_opened() {
        let mut state = create_cache_index("malformed_rows_are_dropped_when_the_index_is_opened");

        let request_headers = HeaderList::new();
        let response_headers = headers(&[("Cache-Control", "max-age=60")]);

        for cache_key in 1..=5 {
            create_entry_of_size(
                &mut state.index,
                cache_key,
                "https://example.com",
                &request_headers,
                &response_headers,
                10,
            )
            .unwrap();
        }

        for (cache_key, change) in [
            (1, "request_headers = NULL"),
            (2, "last_access_time = NULL"),
            (3, "data_size = 9223372036854775807"),
            (4, "response_time = 'late'"),
        ] {
            state
                .database
                .execute_raw(&format!(
                    "UPDATE CacheIndex SET {change} WHERE cache_key = {};",
                    key_literal(cache_key)
                ))
                .unwrap();
        }

        let mut reloaded_index = state.reloaded_index();
        for cache_key in 1..=4 {
            assert!(reloaded_index.find_entry(&key(cache_key), &request_headers).is_none());
        }
        assert!(reloaded_index.find_entry(&key(5), &request_headers).is_some());

        assert_eq!(
            reloaded_index
                .estimate_cache_size_accessed_since(UnixDateTime::earliest())
                .total,
            10 + 25
        );

        create_entry_of_size(
            &mut reloaded_index,
            6,
            "https://example.com",
            &request_headers,
            &response_headers,
            10,
        )
        .unwrap();
        reloaded_index.set_maximum_disk_cache_size(40);
        reloaded_index.remove_entries_exceeding_cache_limit(&mut |_, _| {});
        assert!(
            reloaded_index
                .estimate_cache_size_accessed_since(UnixDateTime::earliest())
                .total
                <= 40
        );
    }

    #[test]
    fn clearing_every_entry_does_not_depend_on_row_contents() {
        let mut state = create_cache_index("clearing_every_entry_does_not_depend_on_row_contents");

        let request_headers = HeaderList::new();
        let response_headers = headers(&[("Cache-Control", "max-age=60")]);

        for cache_key in 1..=2 {
            create_entry_of_size(
                &mut state.index,
                cache_key,
                "https://example.com",
                &request_headers,
                &response_headers,
                10,
            )
            .unwrap();
        }
        state
            .database
            .execute_raw(&format!(
                "UPDATE CacheIndex SET last_access_time = NULL WHERE cache_key = {};",
                key_literal(1)
            ))
            .unwrap();

        let mut removed_entries = Vec::new();
        state
            .index
            .remove_entries_accessed_since(UnixDateTime::earliest(), |cache_key, _| {
                removed_entries.push(cache_key.bytes[31]);
                Ok(())
            })
            .unwrap();

        assert_eq!(removed_entries.len(), 2);
        assert!(state.index.find_entry(&key(1), &request_headers).is_none());
        assert!(state.index.find_entry(&key(2), &request_headers).is_none());

        let mut reloaded_index = state.reloaded_index();
        assert!(reloaded_index.find_entry(&key(1), &request_headers).is_none());
    }

    #[test]
    fn overflowing_cache_size_sums_do_not_abort() {
        let mut state = create_cache_index("overflowing_cache_size_sums_do_not_abort");

        let request_headers = HeaderList::new();
        let response_headers = headers(&[("Cache-Control", "max-age=60")]);

        create_entry_of_size(
            &mut state.index,
            1,
            "https://example.com",
            &request_headers,
            &response_headers,
            10,
        )
        .unwrap();
        state
            .database
            .execute_raw(&format!(
                "UPDATE CacheIndex SET data_size = 9223372036854775807, request_headers = x'', response_headers = x'' WHERE cache_key = {};",
                key_literal(1)
            ))
            .unwrap();

        create_entry_of_size(
            &mut state.index,
            2,
            "https://example.com",
            &request_headers,
            &response_headers,
            10,
        )
        .unwrap();
        state.index.set_maximum_disk_cache_size(40);
        state.index.remove_entries_exceeding_cache_limit(&mut |_, _| {});
        let _ = state.index.estimate_cache_size_accessed_since(UnixDateTime::earliest());
    }

    #[test]
    fn stored_vary_wildcard_does_not_match() {
        let mut state = create_cache_index("stored_vary_wildcard_does_not_match");

        let request_headers = HeaderList::new();
        let response_headers = headers(&[("Cache-Control", "max-age=60"), ("Vary", "*")]);

        create_entry_of_size(
            &mut state.index,
            1,
            "https://example.com",
            &request_headers,
            &response_headers,
            10,
        )
        .unwrap();

        let mut reloaded_index = state.reloaded_index();
        assert!(reloaded_index.find_entry(&key(1), &request_headers).is_none());
    }

    #[test]
    fn access_profile_and_eviction_by_last_access_time() {
        let mut state = create_cache_index("access_profile_and_eviction_by_last_access_time");

        let size_changes = Rc::new(Cell::new(0));
        state.index.on_total_estimated_size_change = Some(Box::new({
            let size_changes = Rc::clone(&size_changes);
            move || size_changes.set(size_changes.get() + 1)
        }));

        let request_headers = HeaderList::new();
        let response_headers = HeaderList::new();

        for (cache_key, data_size) in [(1, 10), (2, 20), (3, 40)] {
            create_entry_of_size(
                &mut state.index,
                cache_key,
                &format!("https://example.com/{cache_key}"),
                &request_headers,
                &response_headers,
                data_size,
            )
            .unwrap();
        }
        assert_eq!(size_changes.get(), 3);

        // Entries 1 and 2 were last used in the same minute, entry 3 five minutes later.
        for (cache_key, last_access_time) in [(1, 60_000), (2, 119_999), (3, 360_000)] {
            state
                .database
                .execute_raw(&format!(
                    "UPDATE CacheIndex SET last_access_time = {last_access_time} WHERE cache_key = {};",
                    key_literal(cache_key)
                ))
                .unwrap();
        }

        let buckets = state.index.access_profile(Duration::from_seconds(60));
        assert_eq!(
            buckets,
            [
                CacheAccessBucket {
                    last_access_time: UnixDateTime::from_milliseconds_since_epoch(360_000),
                    size: 40
                },
                CacheAccessBucket {
                    last_access_time: UnixDateTime::from_milliseconds_since_epoch(60_000),
                    size: 30
                },
            ]
        );

        let mut removed_entries = Vec::new();
        state.index.remove_entries_accessed_before(
            UnixDateTime::from_milliseconds_since_epoch(360_000),
            &mut |cache_key, _| removed_entries.push(cache_key.bytes[31]),
        );
        removed_entries.sort_unstable();
        assert_eq!(removed_entries, [1, 2]);
        assert_eq!(state.index.total_estimated_size(), 40);
        assert!(size_changes.get() >= 5);
        assert!(state.index.find_entry(&key(3), &request_headers).is_some());
        assert!(state.index.find_entry(&key(1), &request_headers).is_none());
    }
}

mod disk_cache {
    use super::*;

    #[derive(Default)]
    struct TestCacheRequest {
        unblocked_count: Cell<usize>,
        activity: Cell<Option<Instant>>,
    }

    impl CacheRequest for TestCacheRequest {
        fn is_revalidation_request(&self) -> bool {
            false
        }

        fn notify_request_unblocked(&self) {
            self.unblocked_count.set(self.unblocked_count.get() + 1);
        }

        fn last_activity_time(&self) -> Option<Instant> {
            self.activity.get()
        }
    }

    type DeferredFunctions = Rc<RefCell<Vec<Box<dyn FnOnce()>>>>;

    struct TestDiskCache {
        disk_cache: DiskCache,
        deferred_functions: DeferredFunctions,
        _cache_root: TemporaryDirectory,
    }

    impl TestDiskCache {
        fn new(name: &str) -> Self {
            let cache_root = TemporaryDirectory::new(name);
            let deferred_functions = DeferredFunctions::default();
            let disk_cache = DiskCache::create(Mode::Testing, &cache_root.path, {
                let deferred_functions = Rc::clone(&deferred_functions);
                move |function| deferred_functions.borrow_mut().push(function)
            })
            .unwrap()
            .unwrap();

            Self {
                disk_cache,
                deferred_functions,
                _cache_root: cache_root,
            }
        }

        fn run_deferred_functions(&self) {
            let deferred_functions = std::mem::take(&mut *self.deferred_functions.borrow_mut());
            for function in deferred_functions {
                function();
            }
        }
    }

    impl std::ops::Deref for TestDiskCache {
        type Target = DiskCache;

        fn deref(&self) -> &DiskCache {
            &self.disk_cache
        }
    }

    fn create_request() -> (Rc<TestCacheRequest>, Rc<dyn CacheRequest>) {
        let request = Rc::new(TestCacheRequest::default());
        (Rc::clone(&request), request)
    }

    fn create_cacheable_request_headers() -> HeaderList {
        headers(&[(TEST_CACHE_ENABLED_HEADER, "1")])
    }

    fn create_cacheable_response_headers() -> HeaderList {
        headers(&[("Cache-Control", "max-age=60")])
    }

    fn partition(partition: &str) -> Vec<u16> {
        partition.encode_utf16().collect()
    }

    fn test_partition() -> Vec<u16> {
        partition("https://example.com https://example.com")
    }

    fn create_cache_entry_in_partition(
        disk_cache: &DiskCache,
        request: &Rc<dyn CacheRequest>,
        partition: &[u16],
        url: &str,
        request_headers: &HeaderList,
    ) -> CacheEntryWriter {
        disk_cache
            .create_entry(request, partition, url, b"GET", request_headers, UnixDateTime::now())
            .expect("Cache entry was unexpectedly open")
            .unwrap()
    }

    fn create_cache_entry(
        disk_cache: &DiskCache,
        request: &Rc<dyn CacheRequest>,
        url: &str,
        request_headers: &HeaderList,
    ) -> CacheEntryWriter {
        create_cache_entry_in_partition(disk_cache, request, &test_partition(), url, request_headers)
    }

    fn open_cache_entry_with_mode(
        disk_cache: &DiskCache,
        request: &Rc<dyn CacheRequest>,
        url: &str,
        request_headers: &HeaderList,
        cache_mode: CacheMode,
    ) -> Option<CacheEntryReader> {
        disk_cache
            .open_entry(
                request,
                &test_partition(),
                url,
                b"GET",
                request_headers,
                cache_mode,
                OpenMode::Read,
            )
            .expect("Cache entry was unexpectedly open")
    }

    fn open_cache_entry(
        disk_cache: &DiskCache,
        request: &Rc<dyn CacheRequest>,
        url: &str,
        request_headers: &HeaderList,
    ) -> Option<CacheEntryReader> {
        open_cache_entry_with_mode(disk_cache, request, url, request_headers, CacheMode::Default)
    }

    fn store_cache_entry(
        disk_cache: &DiskCache,
        request: &Rc<dyn CacheRequest>,
        url: &str,
        request_headers: &HeaderList,
        response_headers: &HeaderList,
        body: &[u8],
    ) {
        let mut writer = create_cache_entry(disk_cache, request, url, request_headers);
        writer
            .write_status_and_reason(200, Some("OK"), request_headers, response_headers)
            .unwrap();
        writer.write_data(body).unwrap();
        writer.flush(request_headers).unwrap();
    }

    fn read_body(body_file: &CacheEntryBodyFile) -> Vec<u8> {
        let mut file = &body_file.file;
        file.seek(SeekFrom::Start(body_file.offset)).unwrap();

        let mut body = Vec::new();
        file.take(body_file.size).read_to_end(&mut body).unwrap();
        body
    }

    fn path_of_cache_entry(disk_cache: &DiskCache, url: &str) -> PathBuf {
        let cache_key = create_cache_key(&test_partition(), url.as_bytes(), b"GET");
        path_for_cache_entry(disk_cache.cache_directory(), &cache_key, &CacheDigest::default())
    }

    fn total_cache_size(disk_cache: &DiskCache) -> u64 {
        disk_cache
            .estimate_cache_size_accessed_since(UnixDateTime::earliest())
            .total
    }

    #[test]
    fn no_cache_request_for_fresh_entry_without_validators_goes_to_the_network() {
        let disk_cache = TestDiskCache::new("no_cache_request_for_fresh_entry_without_validators_goes_to_the_network");
        let (_, request) = create_request();

        let url = "https://example.com/resource";
        let request_headers = create_cacheable_request_headers();
        store_cache_entry(
            &disk_cache,
            &request,
            url,
            &request_headers,
            &create_cacheable_response_headers(),
            b"hello",
        );

        assert!(open_cache_entry_with_mode(&disk_cache, &request, url, &request_headers, CacheMode::NoCache).is_none());

        let validated_url = "https://example.com/validated";
        let validated_response_headers = headers(&[("Cache-Control", "max-age=60"), ("ETag", "\"v1\"")]);
        store_cache_entry(
            &disk_cache,
            &request,
            validated_url,
            &request_headers,
            &validated_response_headers,
            b"hello",
        );

        let mut reader = open_cache_entry_with_mode(
            &disk_cache,
            &request,
            validated_url,
            &request_headers,
            CacheMode::NoCache,
        )
        .unwrap();
        assert_eq!(reader.revalidation_type(), RevalidationType::MustRevalidate);
        reader.revalidation_failed();
    }

    #[test]
    fn request_with_its_own_preconditions_does_not_revalidate_stored_response() {
        let disk_cache = TestDiskCache::new("request_with_its_own_preconditions_does_not_revalidate_stored_response");
        let (_, request) = create_request();

        let url = "https://example.com/resource";
        let request_headers = create_cacheable_request_headers();
        let response_headers = headers(&[("Cache-Control", "max-age=60"), ("ETag", "\"old\"")]);
        store_cache_entry(&disk_cache, &request, url, &request_headers, &response_headers, b"old");

        let conditional_request_headers =
            headers(&[(TEST_CACHE_ENABLED_HEADER, "1"), ("If-None-Match", "\"current\"")]);
        assert!(
            open_cache_entry_with_mode(
                &disk_cache,
                &request,
                url,
                &conditional_request_headers,
                CacheMode::NoCache
            )
            .is_none()
        );

        let mut writer = create_cache_entry(&disk_cache, &request, url, &conditional_request_headers);
        let not_modified_headers = headers(&[("Cache-Control", "max-age=60"), ("ETag", "\"current\"")]);
        assert!(
            writer
                .write_status_and_reason(
                    304,
                    Some("Not Modified"),
                    &conditional_request_headers,
                    &not_modified_headers
                )
                .is_err()
        );

        let reader = open_cache_entry(&disk_cache, &request, url, &request_headers).unwrap();
        assert_eq!(reader.status_code(), 200);
        assert_eq!(reader.reason_phrase(), Some("OK"));
    }

    #[test]
    fn revalidation_that_outgrows_entry_size_limit_removes_entry() {
        let disk_cache = TestDiskCache::new("revalidation_that_outgrows_entry_size_limit_removes_entry");
        disk_cache.set_maximum_disk_cache_size(800);
        let (_, request) = create_request();

        let url = "https://example.com/resource";
        let request_headers = create_cacheable_request_headers();
        let response_headers = headers(&[("Cache-Control", "no-cache"), ("ETag", "\"v1\"")]);
        store_cache_entry(
            &disk_cache,
            &request,
            url,
            &request_headers,
            &response_headers,
            b"hello",
        );

        let mut reader = open_cache_entry(&disk_cache, &request, url, &request_headers).unwrap();
        assert_eq!(reader.revalidation_type(), RevalidationType::MustRevalidate);

        reader.revalidation_succeeded(
            &headers(&[("ETag", "\"v1\""), ("X-Large", &"x".repeat(200))]),
            UnixDateTime::now(),
            UnixDateTime::now(),
            false,
        );
        let _ = reader.take_body_file();

        assert!(open_cache_entry(&disk_cache, &request, url, &request_headers).is_none());
    }

    #[test]
    fn writing_beyond_entry_size_limit_abandons_entry() {
        let disk_cache = TestDiskCache::new("writing_beyond_entry_size_limit_abandons_entry");
        disk_cache.set_maximum_disk_cache_size(800);
        let (_, request) = create_request();

        let url = "https://example.com/resource";
        let request_headers = create_cacheable_request_headers();
        let response_headers = create_cacheable_response_headers();

        let mut writer = create_cache_entry(&disk_cache, &request, url, &request_headers);
        writer
            .write_status_and_reason(200, Some("OK"), &request_headers, &response_headers)
            .unwrap();
        let chunk = [b'x'; 60];
        writer.write_data(&chunk).unwrap();
        assert!(writer.write_data(&chunk).is_err());

        let mut replacement_writer = create_cache_entry(&disk_cache, &request, url, &request_headers);
        replacement_writer.remove_incomplete_entry();

        assert!(open_cache_entry(&disk_cache, &request, url, &request_headers).is_none());
    }

    #[test]
    fn fields_received_after_the_header_section_are_not_stored() {
        let disk_cache = TestDiskCache::new("fields_received_after_the_header_section_are_not_stored");
        let (_, request) = create_request();

        let url = "https://example.com/resource";
        let request_headers = create_cacheable_request_headers();
        let mut response_headers = create_cacheable_response_headers();

        let mut writer = create_cache_entry(&disk_cache, &request, url, &request_headers);
        writer
            .write_status_and_reason(200, Some("OK"), &request_headers, &response_headers)
            .unwrap();
        writer.write_data(b"hello").unwrap();

        response_headers.append(Header::new("Vary", "*"));
        response_headers.append(Header::new("X-Trailer", "value"));
        writer.flush(&request_headers).unwrap();

        let reader = open_cache_entry(&disk_cache, &request, url, &request_headers).unwrap();
        assert!(!reader.response_headers().contains(b"Vary"));
        assert!(!reader.response_headers().contains(b"X-Trailer"));
    }

    #[test]
    fn unreadable_entry_is_removed() {
        let disk_cache = TestDiskCache::new("unreadable_entry_is_removed");
        let (_, request) = create_request();

        let url = "https://example.com/script.js";
        let request_headers = create_cacheable_request_headers();
        store_cache_entry(
            &disk_cache,
            &request,
            url,
            &request_headers,
            &create_cacheable_response_headers(),
            b"console.log('hello');",
        );

        let path = path_of_cache_entry(&disk_cache, url);
        std::fs::write(&path, b"garbage").unwrap();

        assert!(open_cache_entry(&disk_cache, &request, url, &request_headers).is_none());
        assert!(!path.exists());
        assert_eq!(total_cache_size(&disk_cache), 0);
    }

    #[test]
    fn entry_whose_body_prefix_is_truncated_is_removed() {
        let disk_cache = TestDiskCache::new("entry_whose_body_prefix_is_truncated_is_removed");
        let (_, request) = create_request();

        let url = "https://example.com/script.js";
        let request_headers = create_cacheable_request_headers();
        store_cache_entry(
            &disk_cache,
            &request,
            url,
            &request_headers,
            &create_cacheable_response_headers(),
            b"console.log('hello');",
        );

        let path = path_of_cache_entry(&disk_cache, url);
        {
            let contents = std::fs::read(&path).unwrap();
            let body_offset = contents
                .windows(b"console.log".len())
                .position(|window| window == b"console.log")
                .unwrap();
            let file = File::options().write(true).open(&path).unwrap();
            file.set_len(body_offset as u64 + 5).unwrap();
        }

        let mut reader = open_cache_entry(&disk_cache, &request, url, &request_headers).unwrap();
        assert!(reader.read_body_prefix(1445).is_err());

        assert!(open_cache_entry(&disk_cache, &request, url, &request_headers).is_none());
        assert!(!path.exists());
        assert_eq!(total_cache_size(&disk_cache), 0);
    }

    // Make unlinking the entry fail even if the tests run with elevated privileges.
    fn block_removal(path: &Path) {
        std::fs::rename(path, path.with_extension("saved")).unwrap();
        std::fs::create_dir(path).unwrap();
    }

    fn allow_removal(path: &Path) {
        std::fs::remove_dir(path).unwrap();
        std::fs::rename(path.with_extension("saved"), path).unwrap();
    }

    #[test]
    fn clearing_the_cache_keeps_track_of_files_that_could_not_be_removed() {
        let cache = TestDiskCache::new("clearing_the_cache_keeps_track_of_files_that_could_not_be_removed");
        let (_, request) = create_request();
        let request_headers = create_cacheable_request_headers();
        let response_headers = headers(&[("Cache-Control", "max-age=60"), ("ETag", "\"v1\"")]);
        let url = "https://example.com/blocked";
        store_cache_entry(&cache, &request, url, &request_headers, &response_headers, b"blocked");
        let other = "https://example.com/other";
        store_cache_entry(&cache, &request, other, &request_headers, &response_headers, b"other");
        let mut reader =
            open_cache_entry_with_mode(&cache, &request, url, &request_headers, CacheMode::NoCache).unwrap();
        assert_eq!(reader.revalidation_type(), RevalidationType::MustRevalidate);

        let path = path_of_cache_entry(&cache, url);
        block_removal(&path);
        assert!(cache.remove_entries_accessed_since(UnixDateTime::earliest()).is_err());
        assert!(!path_of_cache_entry(&cache, other).exists());

        // A replacement response arrives while the file is still blocked.
        reader.revalidation_failed();
        drop(reader);

        // A failed read must not make the file invisible to the next clear.
        assert!(open_cache_entry(&cache, &request, url, &request_headers).is_none());
        assert!(cache.remove_entries_accessed_since(UnixDateTime::earliest()).is_err());

        allow_removal(&path);
        cache.remove_entries_accessed_since(UnixDateTime::earliest()).unwrap();
        assert!(!path.exists());
        assert_eq!(total_cache_size(&cache), 0);
    }

    #[test]
    fn invalidation_does_not_forget_a_file_that_could_not_be_cleared() {
        let root = TemporaryDirectory::new("invalidation_does_not_forget_a_file_that_could_not_be_cleared");
        let open = || DiskCache::create(Mode::Normal, &root.path, |_| {}).unwrap().unwrap();
        let cache = open();
        let (_, request) = create_request();
        let request_headers = create_cacheable_request_headers();
        let url = "https://example.com/blocked";
        let since = UnixDateTime::now();
        store_cache_entry(
            &cache,
            &request,
            url,
            &request_headers,
            &create_cacheable_response_headers(),
            b"cached",
        );

        let path = path_of_cache_entry(&cache, url);
        block_removal(&path);
        assert!(cache.remove_entries_accessed_since(since).is_err());
        cache.invalidate(&test_partition(), url);
        assert!(cache.remove_entries_accessed_since(since).is_err());
        drop(cache);

        allow_removal(&path);
        let cache = open();
        assert!(open_cache_entry(&cache, &request, url, &request_headers).is_none());
        cache
            .remove_entries_accessed_since(since + Duration::from_seconds(60))
            .unwrap();
        assert!(path.exists());
        cache.remove_entries_accessed_since(since).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn invalidation_still_forces_a_miss_when_the_file_and_row_cannot_be_removed() {
        for can_update in [true, false] {
            let root = TemporaryDirectory::new("invalidation_with_blocked_file_and_index");
            let open = || DiskCache::create(Mode::Normal, &root.path, |_| {}).unwrap().unwrap();
            let cache = open();
            let (_, request) = create_request();
            let headers = create_cacheable_request_headers();
            let response = create_cacheable_response_headers();
            let url = "https://example.com/changed";
            let since = UnixDateTime::now();
            store_cache_entry(&cache, &request, url, &headers, &response, b"old");
            let path = path_of_cache_entry(&cache, url);
            block_removal(&path);
            let database = Database::create(cache.cache_directory(), INDEX_DATABASE).unwrap();
            if can_update {
                database
                    .execute_raw("CREATE TRIGGER FailRemoval BEFORE DELETE ON CacheIndex BEGIN SELECT RAISE(ABORT, 'blocked'); END;")
                    .unwrap();
            } else {
                database.execute_raw("BEGIN IMMEDIATE;").unwrap();
            }
            cache.invalidate(&test_partition(), url);
            allow_removal(&path);
            assert!(open_cache_entry(&cache, &request, url, &headers).is_none());
            if can_update {
                database.execute_raw("DROP TRIGGER FailRemoval;").unwrap();
            } else {
                database.execute_raw("ROLLBACK;").unwrap();
            }
            drop(database);

            // Force another lookup from disk even if the first miss was cached.
            for number in 0..crate::disk_cache::index::MAXIMUM_LOADED_CACHE_KEY_COUNT {
                let other = format!("https://example.com/{number}");
                assert!(open_cache_entry(&cache, &request, &other, &headers).is_none());
            }
            assert!(open_cache_entry_with_mode(&cache, &request, url, &headers, CacheMode::ForceCache).is_none());
            if can_update {
                drop(cache);
                let cache = open();
                assert!(open_cache_entry(&cache, &request, url, &headers).is_none());
                cache.remove_entries_accessed_since(since).unwrap();
                assert!(!path.exists());
                assert_eq!(total_cache_size(&cache), 0);
            } else {
                store_cache_entry(&cache, &request, url, &headers, &response, b"new");
                assert!(open_cache_entry(&cache, &request, url, &headers).is_some());
            }
        }
    }

    #[test]
    fn an_index_that_was_never_written_to_the_disk_is_replaced() {
        let root = TemporaryDirectory::new("an_index_that_was_never_written_to_the_disk_is_replaced");
        let open = || DiskCache::create(Mode::Normal, &root.path, |_| {}).map(Option::unwrap);
        let cache_directory = DiskCache::directory_for(Mode::Normal, &root.path);
        std::fs::create_dir_all(&cache_directory).unwrap();
        std::fs::write(cache_directory.join(format!("{INDEX_DATABASE}.db")), [0; 4096]).unwrap();

        let (_, request) = create_request();
        let request_headers = create_cacheable_request_headers();
        let url = "https://example.com/stored";
        let cache = open().unwrap();
        store_cache_entry(
            &cache,
            &request,
            url,
            &request_headers,
            &create_cacheable_response_headers(),
            b"stored",
        );
        drop(cache);

        let cache = open().unwrap();
        assert!(open_cache_entry(&cache, &request, url, &request_headers).is_some());
    }

    #[test]
    fn opening_waits_for_a_locked_index() {
        let root = TemporaryDirectory::new("open_with_locked_index");
        let open = || DiskCache::create(Mode::Normal, &root.path, |_| {}).map(Option::unwrap);
        let cache_directory = open().unwrap().cache_directory().to_owned();

        let (report_locked, locked) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let database = Database::create(&cache_directory, INDEX_DATABASE).unwrap();
            database
                .execute_raw("PRAGMA locking_mode=EXCLUSIVE; BEGIN IMMEDIATE; COMMIT;")
                .unwrap();
            report_locked.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(50));
        });
        locked.recv().unwrap();

        assert!(open().is_ok());
        holder.join().unwrap();
    }

    #[test]
    fn retrying_a_clear_after_the_index_was_locked() {
        #[derive(Debug)]
        enum Cleanup {
            Invalidate,
            Evict,
            RemoveReader,
        }

        for cleanup in [Cleanup::Invalidate, Cleanup::Evict, Cleanup::RemoveReader] {
            let root = TemporaryDirectory::new("clear_with_locked_index");
            let open = || DiskCache::create(Mode::Normal, &root.path, |_| {}).unwrap().unwrap();
            let cache = open();
            let (_, request) = create_request();
            let request_headers = create_cacheable_request_headers();
            let url = "https://example.com/blocked";
            let since = UnixDateTime::now();
            store_cache_entry(
                &cache,
                &request,
                url,
                &request_headers,
                &create_cacheable_response_headers(),
                b"cached",
            );
            let path = path_of_cache_entry(&cache, url);
            block_removal(&path);
            let lock = Database::create(cache.cache_directory(), INDEX_DATABASE).unwrap();
            lock.execute_raw("BEGIN IMMEDIATE;").unwrap();
            assert!(cache.remove_entries_accessed_since(since).is_err());
            lock.execute_raw("ROLLBACK;").unwrap();

            match cleanup {
                Cleanup::Invalidate => cache.invalidate(&test_partition(), url),
                Cleanup::Evict => {
                    let before = since + Duration::from_seconds(60);
                    // The eviction itself may be unable to save the retry record.
                    lock.execute_raw(
                        "CREATE TRIGGER FailRemoval BEFORE INSERT ON CacheIndex
                        BEGIN SELECT RAISE(ABORT, 'blocked'); END;",
                    )
                    .unwrap();
                    cache.remove_entries_accessed_before(before);
                    assert_ne!(total_cache_size(&cache), 0);
                    lock.execute_raw("DROP TRIGGER FailRemoval;").unwrap();
                    cache.remove_entries_accessed_before(before);
                }
                Cleanup::RemoveReader => {
                    allow_removal(&path);
                    let first = open_cache_entry(&cache, &request, url, &request_headers).unwrap();
                    let second = open_cache_entry(&cache, &request, url, &request_headers).unwrap();
                    block_removal(&path);
                    // The first reader can only invalidate in memory. The second can update the row.
                    lock.execute_raw("BEGIN IMMEDIATE;").unwrap();
                    first.remove();
                    lock.execute_raw("ROLLBACK;").unwrap();
                    assert_ne!(cache.estimated_size(), 0);
                    second.remove();
                }
            }
            assert_eq!(total_cache_size(&cache), 0);
            assert_eq!(cache.estimated_size(), 0);
            assert!(cache.access_profile(Duration::from_seconds(60)).is_empty());

            // Older versions only look in CacheIndex when clearing a live cache.
            let mut rows = Vec::new();
            lock.prepare_statement("SELECT url, request_headers, response_headers, last_access_time FROM CacheIndex;")
                .unwrap()
                .execute(&[], |row| {
                    rows.push((row.text(0), row.blob(1), row.blob(2), row.integer(3)));
                })
                .unwrap();
            assert_eq!(rows.len(), 1, "{cleanup:?}");
            let (stored_url, stored_request, response, last_access) = &rows[0];
            assert!(stored_url.is_empty() && stored_request.is_empty());
            assert_eq!(response, b"Vary:*\n");
            assert!(*last_access >= since.milliseconds_since_epoch());

            drop(lock);
            drop(cache);

            let cache = open();
            assert_eq!(cache.estimated_size(), 0);
            allow_removal(&path);
            assert!(open_cache_entry(&cache, &request, url, &request_headers).is_none());
            cache.remove_entries_accessed_since(since).unwrap();
            assert!(!path.exists(), "{cleanup:?}");
        }
    }

    #[test]
    fn dropping_an_expired_response_does_not_forget_a_failed_clear() {
        let cache = TestDiskCache::new("dropping_an_expired_response_does_not_forget_a_failed_clear");
        let (_, request) = create_request();
        let request_headers = create_cacheable_request_headers();
        let response_headers = headers(&[("Cache-Control", "max-age=0")]);
        let url = "https://example.com/expired";
        store_cache_entry(&cache, &request, url, &request_headers, &response_headers, b"expired");
        let path = path_of_cache_entry(&cache, url);
        block_removal(&path);
        assert!(cache.remove_entries_accessed_since(UnixDateTime::earliest()).is_err());

        // Obtain the expired reader before asking it to remove the entry, so we can
        // make that unlink fail independently of the permissions of the test process.
        allow_removal(&path);
        let reader =
            open_cache_entry_with_mode(&cache, &request, url, &request_headers, CacheMode::ForceCache).unwrap();
        block_removal(&path);
        reader.remove();
        drop(reader);
        assert!(cache.remove_entries_accessed_since(UnixDateTime::earliest()).is_err());

        allow_removal(&path);
        cache.remove_entries_accessed_since(UnixDateTime::earliest()).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn clearing_the_cache_removes_responses_still_being_written() {
        let disk_cache = TestDiskCache::new("clearing_the_cache_removes_responses_still_being_written");
        let (_, request) = create_request();

        let url = "https://example.com/resource";
        let request_headers = create_cacheable_request_headers();
        let response_headers = create_cacheable_response_headers();

        let mut writer = create_cache_entry(&disk_cache, &request, url, &request_headers);
        writer
            .write_status_and_reason(200, Some("OK"), &request_headers, &response_headers)
            .unwrap();
        writer.write_data(b"hello").unwrap();
        let temporary_path = path_of_cache_entry(&disk_cache, url).with_extension("tmp");
        assert!(temporary_path.exists());

        disk_cache
            .remove_entries_accessed_since(UnixDateTime::earliest())
            .unwrap();

        assert!(!temporary_path.exists());
        assert!(writer.flush(&request_headers).is_err());
        assert!(open_cache_entry(&disk_cache, &request, url, &request_headers).is_none());
    }

    #[test]
    fn a_failed_clear_can_find_an_unfinished_response_after_its_writer_is_gone() {
        let root = TemporaryDirectory::new("clear_unfinished_response");
        let open = || DiskCache::create(Mode::Normal, &root.path, |_| {}).unwrap().unwrap();
        let cache = open();
        let (_, request) = create_request();
        let url = "https://example.com/unfinished";
        let request_headers = create_cacheable_request_headers();
        let since = UnixDateTime::now();
        let mut writer = create_cache_entry(&cache, &request, url, &request_headers);
        writer
            .write_status_and_reason(200, Some("OK"), &request_headers, &create_cacheable_response_headers())
            .unwrap();
        writer.write_data(&[b'x'; 16384]).unwrap();
        let path = path_of_cache_entry(&cache, url).with_extension("tmp");
        let other = cache.cache_directory().join("unrelated.tmp");
        std::fs::write(&other, b"other").unwrap();

        block_removal(&path);
        assert!(cache.remove_entries_accessed_since(since).is_err());
        drop(writer);
        assert!(cache.remove_entries_accessed_since(since).is_err());
        drop(cache);

        let cache = open();
        assert!(cache.remove_entries_accessed_since(since).is_err());
        allow_removal(&path);
        cache.remove_entries_accessed_since(since).unwrap();
        assert!(!path.exists());
        assert!(other.exists());
    }

    #[test]
    fn clearing_the_cache_finds_renamed_responses_missing_from_the_index() {
        let root = TemporaryDirectory::new("clear_unindexed_response");
        let open = || DiskCache::create(Mode::Normal, &root.path, |_| {}).unwrap().unwrap();
        let cache = open();
        let (_, request) = create_request();
        let url = "https://example.com/old";
        let request_headers = create_cacheable_request_headers();
        let response_headers = create_cacheable_response_headers();
        store_cache_entry(&cache, &request, url, &request_headers, &response_headers, b"old");
        let old_path = path_of_cache_entry(&cache, url);

        // Simulate a process exit between renaming a response and adding its row to the index.
        let path = path_of_cache_entry(&cache, "https://example.com/unindexed");
        std::fs::copy(&old_path, &path).unwrap();
        drop(cache);

        let cache = open();
        let later = UnixDateTime::now() + Duration::from_seconds(60);
        cache.remove_entries_accessed_since(later).unwrap();
        assert!(!path.exists());
        assert!(open_cache_entry(&cache, &request, url, &request_headers).is_some());

        std::fs::copy(&old_path, &path).unwrap();
        block_removal(&path);
        assert!(cache.remove_entries_accessed_since(UnixDateTime::earliest()).is_err());
        assert!(!old_path.exists());
        drop(cache);

        let cache = open();
        allow_removal(&path);
        cache.remove_entries_accessed_since(UnixDateTime::earliest()).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn connection_specific_cache_policy_does_not_allow_storage() {
        let disk_cache = TestDiskCache::new("connection_specific_cache_policy_does_not_allow_storage");
        let (_, request) = create_request();

        let url = "https://example.com/redirect";
        let request_headers = create_cacheable_request_headers();
        let response_headers = headers(&[
            ("Connection", "Cache-Control"),
            ("Cache-Control", "max-age=3600"),
            ("Location", "https://example.com/target"),
        ]);

        let mut writer = create_cache_entry(&disk_cache, &request, url, &request_headers);
        assert!(
            writer
                .write_status_and_reason(302, Some("Found"), &request_headers, &response_headers)
                .is_err()
        );
    }

    #[test]
    fn a_response_that_cannot_be_stored_removes_the_stored_response_it_replaces() {
        let disk_cache = TestDiskCache::new("a_response_that_cannot_be_stored_removes_the_stored_response_it_replaces");
        let (_, request) = create_request();

        let request_headers = create_cacheable_request_headers();
        let response_headers = create_cacheable_response_headers();
        let replace = |url: &str, status_code: u32, new_response_headers: &[(&str, &str)]| {
            store_cache_entry(&disk_cache, &request, url, &request_headers, &response_headers, b"old");
            let mut writer = create_cache_entry(&disk_cache, &request, url, &request_headers);
            assert!(
                writer
                    .write_status_and_reason(status_code, None, &request_headers, &headers(new_response_headers))
                    .is_err()
            );
            open_cache_entry(&disk_cache, &request, url, &request_headers).is_some()
        };

        assert!(!replace(
            "https://example.com/not-stored",
            200,
            &[("Cache-Control", "no-store")]
        ));
        assert!(!replace(
            "https://example.com/sign-in",
            401,
            &[("WWW-Authenticate", "Basic")]
        ));
        assert!(!replace(
            "https://example.com/varies",
            200,
            &[("Cache-Control", "max-age=60"), ("Vary", "Authorization")]
        ));
        assert!(replace("https://example.com/not-modified", 304, &[]));
    }

    #[test]
    fn a_response_that_cannot_be_stored_keeps_the_stored_responses_of_other_requests() {
        let disk_cache =
            TestDiskCache::new("a_response_that_cannot_be_stored_keeps_the_stored_responses_of_other_requests");
        let (_, request) = create_request();

        let url = "https://example.com/page";
        let english = headers(&[(TEST_CACHE_ENABLED_HEADER, "1"), ("Accept-Language", "en")]);
        let german = headers(&[(TEST_CACHE_ENABLED_HEADER, "1"), ("Accept-Language", "de")]);
        let response_headers = headers(&[("Cache-Control", "max-age=60"), ("Vary", "Accept-Language")]);
        store_cache_entry(&disk_cache, &request, url, &english, &response_headers, b"english");
        store_cache_entry(&disk_cache, &request, url, &german, &response_headers, b"german");

        let mut writer = create_cache_entry(&disk_cache, &request, url, &german);
        assert!(
            writer
                .write_status_and_reason(200, None, &german, &headers(&[("Cache-Control", "no-store")]))
                .is_err()
        );

        assert!(open_cache_entry(&disk_cache, &request, url, &german).is_none());
        assert!(open_cache_entry(&disk_cache, &request, url, &english).is_some());
    }

    #[test]
    fn flush_returns_readable_body_file() {
        let disk_cache = TestDiskCache::new("flush_returns_readable_body_file");
        let (_, request) = create_request();

        let url = "https://example.com/script.js";
        let request_headers = create_cacheable_request_headers();
        let response_headers = create_cacheable_response_headers();

        let mut writer = create_cache_entry(&disk_cache, &request, url, &request_headers);
        writer
            .write_status_and_reason(200, Some("OK"), &request_headers, &response_headers)
            .unwrap();
        writer.write_data(b"console.log('hello');").unwrap();

        let body_file = writer.flush_and_take_body_file(&request_headers).unwrap();
        assert_eq!(read_body(&body_file), b"console.log('hello');");
    }

    #[test]
    fn replacing_cache_entry_keeps_existing_body_file_stable() {
        let disk_cache = TestDiskCache::new("replacing_cache_entry_keeps_existing_body_file_stable");
        let (_, request) = create_request();

        let url = "https://example.com/script.js";
        let request_headers = create_cacheable_request_headers();
        let response_headers = create_cacheable_response_headers();

        let mut writer = create_cache_entry(&disk_cache, &request, url, &request_headers);
        writer
            .write_status_and_reason(200, Some("OK"), &request_headers, &response_headers)
            .unwrap();
        writer.write_data(b"console.log('old');").unwrap();

        let old_body_file = writer.flush_and_take_body_file(&request_headers).unwrap();
        assert_eq!(read_body(&old_body_file), b"console.log('old');");

        store_cache_entry(
            &disk_cache,
            &request,
            url,
            &request_headers,
            &response_headers,
            b"console.log('new');",
        );

        assert_eq!(read_body(&old_body_file), b"console.log('old');");
    }

    #[test]
    fn cache_partitions_do_not_share_entries() {
        let disk_cache = TestDiskCache::new("cache_partitions_do_not_share_entries");
        let (_, request) = create_request();

        let url = "https://cdn.example.net/library.js";
        let request_headers = create_cacheable_request_headers();
        let response_headers = create_cacheable_response_headers();

        store_cache_entry(
            &disk_cache,
            &request,
            url,
            &request_headers,
            &response_headers,
            b"console.log('hello');",
        );

        for other_partition in [
            "https://other.example https://example.com",
            "https://example.com https://other.example",
            "https://example.com https://example.com subframe",
            "https://example.com https://example.com cross-site",
        ] {
            let reader = disk_cache.open_entry(
                &request,
                &partition(other_partition),
                url,
                b"GET",
                &request_headers,
                CacheMode::Default,
                OpenMode::Read,
            );
            assert!(matches!(reader, Ok(None)));
        }

        assert!(open_cache_entry(&disk_cache, &request, url, &request_headers).is_some());

        disk_cache
            .remove_entries_accessed_since(UnixDateTime::earliest())
            .unwrap();
    }

    fn open_stale_cache_entry(
        disk_cache: &DiskCache,
        request: &Rc<dyn CacheRequest>,
        url: &str,
        cache_control: &str,
        age_in_seconds: &str,
        cache_mode: CacheMode,
    ) -> Option<CacheEntryReader> {
        let request_headers = create_cacheable_request_headers();
        let response_headers = headers(&[("Cache-Control", cache_control), ("ETag", "\"v1\"")]);
        store_cache_entry(disk_cache, request, url, &request_headers, &response_headers, b"data");

        let stale_request_headers = headers(&[
            (TEST_CACHE_ENABLED_HEADER, "1"),
            (TEST_CACHE_REQUEST_TIME_OFFSET, age_in_seconds),
        ]);

        open_cache_entry_with_mode(disk_cache, request, url, &stale_request_headers, cache_mode)
    }

    #[test]
    fn must_revalidate_overrides_stale_while_revalidate() {
        let disk_cache = TestDiskCache::new("must_revalidate_overrides_stale_while_revalidate");
        let (_, request) = create_request();

        let reader = open_stale_cache_entry(
            &disk_cache,
            &request,
            "https://example.com/must-revalidate-and-swr",
            "max-age=60, stale-while-revalidate=30, must-revalidate",
            "70",
            CacheMode::Default,
        )
        .unwrap();
        assert_eq!(reader.revalidation_type(), RevalidationType::MustRevalidate);
    }

    #[test]
    fn force_cache_reuses_stale_must_revalidate_entries() {
        let disk_cache = TestDiskCache::new("force_cache_reuses_stale_must_revalidate_entries");
        let (_, request) = create_request();

        for (url, cache_mode) in [
            ("https://example.com/force-cache", CacheMode::ForceCache),
            ("https://example.com/only-if-cached", CacheMode::OnlyIfCached),
        ] {
            let reader = open_stale_cache_entry(
                &disk_cache,
                &request,
                url,
                "max-age=60, must-revalidate",
                "120",
                cache_mode,
            )
            .unwrap();
            assert_eq!(reader.revalidation_type(), RevalidationType::None);
        }
    }

    const URL_A: &str = "https://b.example/a15233b41c58b0cc";
    const URL_B: &str = "https://a.example/3a0fafd1c5bfae49";

    #[test]
    fn a_response_to_credentials_of_an_earlier_session_is_validated() {
        let cache_root = TemporaryDirectory::new("credentials-of-an-earlier-session");
        let open_cache = || {
            DiskCache::create(Mode::Normal, &cache_root.path, |_| {})
                .unwrap()
                .unwrap()
        };
        let anonymous = HeaderList::new();
        let with_its_own_credentials = headers(&[("Authorization", "Basic dXNlcjpwYXNzd29yZA==")]);
        let with_a_validator = headers(&[("Cache-Control", "max-age=60"), ("ETag", "\"v1\"")]);
        let without_a_validator = create_cacheable_response_headers();
        let revalidation_type = |disk_cache: &DiskCache, url: &str, request_headers: &HeaderList| {
            let (_, request) = create_request();
            open_cache_entry(disk_cache, &request, url, request_headers).map(|reader| reader.revalidation_type())
        };

        {
            let disk_cache = open_cache();
            let (_, request) = create_request();
            for (url, request_headers, response_headers, sent_stored_authorization) in [
                ("https://example.com/stored", &anonymous, &with_a_validator, true),
                (
                    "https://example.com/stored-without-a-validator",
                    &anonymous,
                    &without_a_validator,
                    true,
                ),
                (
                    "https://example.com/own",
                    &with_its_own_credentials,
                    &with_a_validator,
                    false,
                ),
                ("https://example.com/anonymous", &anonymous, &with_a_validator, false),
            ] {
                let mut writer = create_cache_entry(&disk_cache, &request, url, request_headers);
                if sent_stored_authorization {
                    writer.set_request_sent_stored_authorization();
                }
                writer
                    .write_status_and_reason(200, Some("OK"), request_headers, response_headers)
                    .unwrap();
                writer.write_data(b"body").unwrap();
                writer.flush(request_headers).unwrap();
            }

            assert_eq!(
                revalidation_type(&disk_cache, "https://example.com/stored", &anonymous),
                Some(RevalidationType::None)
            );
            assert_eq!(
                revalidation_type(
                    &disk_cache,
                    "https://example.com/stored-without-a-validator",
                    &anonymous
                ),
                Some(RevalidationType::None)
            );
        }

        let disk_cache = open_cache();
        assert_eq!(
            revalidation_type(&disk_cache, "https://example.com/stored", &anonymous),
            Some(RevalidationType::MustRevalidate)
        );
        assert_eq!(
            revalidation_type(
                &disk_cache,
                "https://example.com/stored-without-a-validator",
                &anonymous
            ),
            None
        );
        assert_eq!(
            revalidation_type(&disk_cache, "https://example.com/own", &with_its_own_credentials),
            Some(RevalidationType::MustRevalidate)
        );
        assert_eq!(
            revalidation_type(&disk_cache, "https://example.com/anonymous", &anonymous),
            Some(RevalidationType::None)
        );
    }

    #[test]
    fn a_cache_only_request_does_not_use_a_response_to_credentials_of_an_earlier_session() {
        let cache_root = TemporaryDirectory::new("cache-only-credentials-of-an-earlier-session");
        let open_cache = || {
            DiskCache::create(Mode::Normal, &cache_root.path, |_| {})
                .unwrap()
                .unwrap()
        };
        let anonymous = HeaderList::new();
        let cache_only = headers(&[("Cache-Control", "only-if-cached")]);
        let response_headers = headers(&[("Cache-Control", "max-age=60"), ("ETag", "\"v1\"")]);
        let revalidation_type =
            |disk_cache: &DiskCache, url: &str, request_headers: &HeaderList, cache_mode: CacheMode| {
                let (_, request) = create_request();
                open_cache_entry_with_mode(disk_cache, &request, url, request_headers, cache_mode)
                    .map(|reader| reader.revalidation_type())
            };

        {
            let disk_cache = open_cache();
            let (_, request) = create_request();
            let mut writer = create_cache_entry(&disk_cache, &request, "https://example.com/stored", &anonymous);
            writer.set_request_sent_stored_authorization();
            writer
                .write_status_and_reason(200, Some("OK"), &anonymous, &response_headers)
                .unwrap();
            writer.write_data(b"body").unwrap();
            writer.flush(&anonymous).unwrap();
            store_cache_entry(
                &disk_cache,
                &request,
                "https://example.com/anonymous",
                &anonymous,
                &response_headers,
                b"body",
            );

            assert_eq!(
                revalidation_type(
                    &disk_cache,
                    "https://example.com/stored",
                    &anonymous,
                    CacheMode::OnlyIfCached
                ),
                Some(RevalidationType::None)
            );
        }

        let disk_cache = open_cache();
        assert_eq!(
            revalidation_type(
                &disk_cache,
                "https://example.com/stored",
                &anonymous,
                CacheMode::OnlyIfCached
            ),
            None
        );
        assert_eq!(
            revalidation_type(
                &disk_cache,
                "https://example.com/stored",
                &cache_only,
                CacheMode::Default
            ),
            None
        );
        assert_eq!(
            revalidation_type(
                &disk_cache,
                "https://example.com/anonymous",
                &anonymous,
                CacheMode::OnlyIfCached
            ),
            Some(RevalidationType::None)
        );
        assert_eq!(
            revalidation_type(
                &disk_cache,
                "https://example.com/stored",
                &anonymous,
                CacheMode::Default
            ),
            Some(RevalidationType::MustRevalidate)
        );
    }

    #[test]
    fn a_response_that_a_request_with_credentials_freshened_is_validated_in_a_later_session() {
        let cache_root = TemporaryDirectory::new("freshened-with-credentials");
        let open_cache = || {
            DiskCache::create(Mode::Normal, &cache_root.path, |_| {})
                .unwrap()
                .unwrap()
        };
        let request_headers = HeaderList::new();
        let response_headers = headers(&[("Cache-Control", "max-age=60"), ("ETag", "\"v1\"")]);
        let urls = [
            ("https://example.com/freshened-with-credentials", false, true),
            ("https://example.com/freshened-without-credentials", false, false),
            ("https://example.com/stored-with-credentials", true, false),
        ];

        {
            let disk_cache = open_cache();
            let (_, request) = create_request();
            for (url, stored_with_credentials, freshened_with_credentials) in urls {
                let mut writer = create_cache_entry(&disk_cache, &request, url, &request_headers);
                if stored_with_credentials {
                    writer.set_request_sent_stored_authorization();
                }
                writer
                    .write_status_and_reason(200, Some("OK"), &request_headers, &response_headers)
                    .unwrap();
                writer.write_data(b"body").unwrap();
                writer.flush(&request_headers).unwrap();

                let mut reader =
                    open_cache_entry_with_mode(&disk_cache, &request, url, &request_headers, CacheMode::NoCache)
                        .unwrap();
                assert_eq!(reader.request_sent_authorization(), stored_with_credentials);
                reader.revalidation_succeeded(
                    &response_headers,
                    UnixDateTime::now(),
                    UnixDateTime::now(),
                    freshened_with_credentials,
                );
                assert_eq!(
                    reader.request_sent_authorization(),
                    stored_with_credentials || freshened_with_credentials
                );
            }
        }

        let disk_cache = open_cache();
        let (_, request) = create_request();
        for (url, stored_with_credentials, freshened_with_credentials) in urls {
            let is_to_credentials = stored_with_credentials || freshened_with_credentials;
            let reader = open_cache_entry(&disk_cache, &request, url, &request_headers).unwrap();
            assert_eq!(reader.request_sent_authorization(), is_to_credentials, "{url}");
            assert_eq!(
                reader.revalidation_type(),
                if is_to_credentials {
                    RevalidationType::MustRevalidate
                } else {
                    RevalidationType::None
                },
                "{url}"
            );
        }
    }

    #[test]
    fn different_resources_do_not_alias_responses() {
        let disk_cache = TestDiskCache::new("different_resources_do_not_alias_responses");
        let (_, request) = create_request();
        let request_headers = create_cacheable_request_headers();
        let mut response_a = create_cacheable_response_headers();
        response_a.append(Header::new("X-Identity", "A"));
        let mut response_b = create_cacheable_response_headers();
        response_b.append(Header::new("X-Identity", "B"));
        store_cache_entry(
            &disk_cache,
            &request,
            URL_A,
            &request_headers,
            &response_a,
            b"response A",
        );
        assert!(open_cache_entry(&disk_cache, &request, URL_B, &request_headers).is_none());
        store_cache_entry(
            &disk_cache,
            &request,
            URL_B,
            &request_headers,
            &response_b,
            b"response B",
        );
        for (url, identity, expected) in [(URL_A, b"A", b"response A"), (URL_B, b"B", b"response B")] {
            let mut reader = open_cache_entry(&disk_cache, &request, url, &request_headers).unwrap();
            assert_eq!(reader.response_headers().get(b"X-Identity"), Some(identity.to_vec()));
            let body_file = reader.take_body_file().unwrap();
            assert_eq!(read_body(&body_file), expected);
        }
        disk_cache.invalidate(&test_partition(), URL_A);
        assert!(open_cache_entry(&disk_cache, &request, URL_A, &request_headers).is_none());
        assert!(open_cache_entry(&disk_cache, &request, URL_B, &request_headers).is_some());
    }

    #[test]
    fn different_resources_do_not_share_writer_activity_or_locks() {
        let disk_cache = TestDiskCache::new("different_resources_do_not_share_writer_activity_or_locks");
        let (test_request_a, request_a) = create_request();
        let (_, request_b) = create_request();
        let request_headers = create_cacheable_request_headers();
        let activity = Instant::now();
        test_request_a.activity.set(Some(activity));
        let mut writer_a = create_cache_entry(&disk_cache, &request_a, URL_A, &request_headers);
        assert_eq!(
            disk_cache.last_activity_time_of_open_entries(&test_partition(), URL_A, b"GET"),
            Some(activity)
        );
        assert_eq!(
            disk_cache.last_activity_time_of_open_entries(&test_partition(), URL_B, b"GET"),
            None
        );
        // This helper fails if B is queued behind A.
        let mut writer_b = create_cache_entry(&disk_cache, &request_b, URL_B, &request_headers);
        writer_a
            .write_status_and_reason(200, Some("OK"), &request_headers, &create_cacheable_response_headers())
            .unwrap();
        writer_b
            .write_status_and_reason(200, Some("OK"), &request_headers, &create_cacheable_response_headers())
            .unwrap();
        disk_cache.invalidate(&test_partition(), URL_A);
        assert!(writer_a.write_data(b"A").is_err());
        writer_b.write_data(b"B").unwrap();
        writer_b.flush(&create_cacheable_request_headers()).unwrap();
        assert!(open_cache_entry(&disk_cache, &request_b, URL_B, &request_headers).is_some());
    }

    #[test]
    fn waiters_are_resumed_only_when_their_exact_resource_closes() {
        let disk_cache = TestDiskCache::new("waiters_are_resumed_only_when_their_exact_resource_closes");
        let (_, holder_a) = create_request();
        let (_, holder_b) = create_request();
        let (test_waiter_a, waiter_a) = create_request();
        let (test_waiter_b, waiter_b) = create_request();
        let request_headers = create_cacheable_request_headers();
        let mut writer_a = create_cache_entry(&disk_cache, &holder_a, URL_A, &request_headers);
        let mut writer_b = create_cache_entry(&disk_cache, &holder_b, URL_B, &request_headers);
        for (waiter, url) in [(&waiter_a, URL_A), (&waiter_b, URL_B)] {
            let result = disk_cache.create_entry(
                waiter,
                &test_partition(),
                url,
                b"GET",
                &request_headers,
                UnixDateTime::now(),
            );
            assert!(matches!(result, Err(CacheHasOpenEntry)));
        }
        writer_a.remove_incomplete_entry();
        assert_eq!(test_waiter_a.unblocked_count.get(), 0);
        disk_cache.run_deferred_functions();
        assert_eq!(test_waiter_a.unblocked_count.get(), 1);
        assert_eq!(test_waiter_b.unblocked_count.get(), 0);
        writer_b.remove_incomplete_entry();
        disk_cache.run_deferred_functions();
        assert_eq!(test_waiter_b.unblocked_count.get(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn body_is_sent_through_a_socket() {
        use std::os::fd::AsFd;
        use std::os::unix::net::UnixStream;

        let disk_cache = TestDiskCache::new("body_is_sent_through_a_socket");
        let (_, request) = create_request();

        let url = "https://example.com/resource";
        let request_headers = create_cacheable_request_headers();
        store_cache_entry(
            &disk_cache,
            &request,
            url,
            &request_headers,
            &create_cacheable_response_headers(),
            b"hello",
        );

        let (sender, mut receiver) = UnixStream::pair().unwrap();
        let mut reader = open_cache_entry(&disk_cache, &request, url, &request_headers).unwrap();
        assert_eq!(
            reader.send_without_blocking(|file, offset, length| {
                transfer_file_through_socket(file, sender.as_fd(), offset, length)
            }),
            SendProgress::Complete { bytes_sent: 5 }
        );
        drop(sender);

        let mut body = Vec::new();
        receiver.read_to_end(&mut body).unwrap();
        assert_eq!(body, b"hello");

        // The entry is closed, so nothing waits for it.
        let writer = disk_cache.create_entry(
            &request,
            &test_partition(),
            url,
            b"GET",
            &request_headers,
            UnixDateTime::now(),
        );
        assert!(matches!(writer, Ok(Some(_))));
    }

    fn rewrite_cache_header(path: &Path, change: impl FnOnce(&mut CacheHeader, &mut File)) {
        let mut file = File::options().read(true).write(true).open(path).unwrap();
        let mut header = CacheHeader::read_from_stream(&mut file).unwrap();
        file.seek(SeekFrom::Start(0)).unwrap();
        change(&mut header, &mut file);
    }

    #[test]
    fn cache_file_for_another_url_is_not_served() {
        let disk_cache = TestDiskCache::new("cache_file_for_another_url_is_not_served");
        let url = "https://example.com/a";
        let other_url = "https://example.com/b";
        let request_headers = create_cacheable_request_headers();
        let (_, request) = create_request();
        store_cache_entry(
            &disk_cache,
            &request,
            url,
            &request_headers,
            &create_cacheable_response_headers(),
            b"body",
        );
        let path = path_of_cache_entry(&disk_cache, url);
        rewrite_cache_header(&path, |header, file| {
            header.url_hash = string_hash(other_url.as_bytes());
            header.write_to_stream(file).unwrap();
            file.write_all(other_url.as_bytes()).unwrap();
        });
        assert!(open_cache_entry(&disk_cache, &request, url, &request_headers).is_none());
        assert!(!path.exists());
    }

    #[test]
    fn cache_file_for_another_key_is_not_served() {
        let disk_cache = TestDiskCache::new("cache_file_for_another_key_is_not_served");
        let url = "https://example.com/a";
        let request_headers = create_cacheable_request_headers();
        let (_, request) = create_request();
        store_cache_entry(
            &disk_cache,
            &request,
            url,
            &request_headers,
            &create_cacheable_response_headers(),
            b"body",
        );
        let path = path_of_cache_entry(&disk_cache, url);
        rewrite_cache_header(&path, |header, file| {
            header.vary_key.bytes[31] ^= 1;
            header.write_to_stream(file).unwrap();
        });
        assert!(open_cache_entry(&disk_cache, &request, url, &request_headers).is_none());
        assert!(!path.exists());
    }

    // NB: Caches that are on disk already have this format, so a change to it has to come with a new cache version.
    #[test]
    fn entry_file_has_the_stored_format() {
        let disk_cache = TestDiskCache::new("entry_file_has_the_stored_format");
        let url = "https://example.com/a";
        let request_headers = create_cacheable_request_headers();
        let (_, request) = create_request();
        store_cache_entry(
            &disk_cache,
            &request,
            url,
            &request_headers,
            &create_cacheable_response_headers(),
            b"body",
        );

        let cache_key = create_cache_key(&test_partition(), url.as_bytes(), b"GET");
        let contents = std::fs::read(path_of_cache_entry(&disk_cache, url)).unwrap();

        let mut expected = Vec::new();
        expected.extend_from_slice(&0xcafe_f00d_u32.to_ne_bytes());
        expected.extend_from_slice(&1u32.to_ne_bytes());
        expected.extend_from_slice(&cache_key.bytes);
        expected.extend_from_slice(&[0; 32]);
        expected.extend_from_slice(&(url.len() as u32).to_ne_bytes());
        expected.extend_from_slice(&string_hash(url.as_bytes()).to_ne_bytes());
        expected.extend_from_slice(&200u32.to_ne_bytes());
        expected.extend_from_slice(&2u32.to_ne_bytes());
        expected.extend_from_slice(&string_hash(b"OK").to_ne_bytes());
        assert_eq!(expected.len() as u64, CacheHeader::STORED_SIZE);
        let header = CacheHeader::read_from_stream(&mut expected.as_slice()).unwrap();
        expected.extend_from_slice(url.as_bytes());
        expected.extend_from_slice(b"OK");
        expected.extend_from_slice(b"body");
        expected.extend_from_slice(&4u64.to_ne_bytes());
        expected.extend_from_slice(&header.hash().to_ne_bytes());
        assert_eq!(contents, expected);

        // NB: These are the hashes that AK gives.
        assert_eq!(string_hash(b""), 0);
        assert_eq!(string_hash(b"OK"), 0x798a_99c4);
    }
}
