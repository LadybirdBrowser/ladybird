/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A log of statistics about the process, which it writes a line of JSON to for each sample that it takes.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::Duration;

use serde_json::{Map, Value, json};

/// How often the process takes a sample.
pub const SAMPLING_INTERVAL: Duration = Duration::from_millis(100);

/// What the allocators of the process say about themselves. The C++ entry point declares the same structure.
#[repr(C)]
#[derive(Default)]
pub struct AllocatorStats {
    has_mimalloc_stats: bool,
    mimalloc_current_rss_bytes: usize,
    mimalloc_peak_rss_bytes: usize,
    mimalloc_current_commit_bytes: usize,
    mimalloc_peak_commit_bytes: usize,
    has_malloc_stats: bool,
    malloc_arena_bytes: usize,
    malloc_allocated_bytes: usize,
    malloc_free_bytes: usize,
    malloc_mmap_bytes: usize,
}

pub type SampleAllocators = unsafe extern "C" fn(stats: *mut AllocatorStats);

pub struct StatsLog {
    path: String,
    process_name: &'static str,
    file: File,
    sample_allocators: Option<SampleAllocators>,
}

impl StatsLog {
    /// Opens the log of this process in a directory. An empty directory leaves logging disabled, without opening a
    /// file.
    pub fn create(
        directory: &str,
        process_name: &'static str,
        sample_allocators: Option<SampleAllocators>,
    ) -> Result<Option<Self>, String> {
        if directory.is_empty() {
            return Ok(None);
        }
        if !Path::new(directory).is_absolute() {
            return Err("--stats-log-dir must be an absolute path".to_owned());
        }
        std::fs::create_dir_all(directory)
            .map_err(|error| format!("Could not create stats log directory '{directory}': {error}"))?;

        let path = format!("{directory}/{process_name}.{}.jsonl", std::process::id());
        let file = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
            .map_err(|error| format!("Could not open stats log '{path}': {error}"))?;
        let is_regular_file = file.metadata().is_ok_and(|metadata| metadata.is_file());
        if !is_regular_file {
            return Err(format!("Stats log '{path}' is not a regular file"));
        }

        ak::warnln!("Stats log: {path}");
        Ok(Some(Self {
            path,
            process_name,
            file,
            sample_allocators,
        }))
    }

    /// Writes a sample of what the allocators say and of what `collect_values` adds to it.
    pub fn sample(&self, collect_values: impl FnOnce(&mut Map<String, Value>)) {
        let mut values = Map::new();

        if let Some(sample_allocators) = self.sample_allocators {
            let mut stats = AllocatorStats::default();
            // SAFETY: The entry point gave a function that fills in the statistics that it is handed.
            unsafe { sample_allocators(&raw mut stats) };
            if stats.has_mimalloc_stats {
                values.insert(
                    "mimalloc.current_rss_bytes".to_owned(),
                    json!(stats.mimalloc_current_rss_bytes),
                );
                values.insert(
                    "mimalloc.peak_rss_bytes".to_owned(),
                    json!(stats.mimalloc_peak_rss_bytes),
                );
                values.insert(
                    "mimalloc.current_commit_bytes".to_owned(),
                    json!(stats.mimalloc_current_commit_bytes),
                );
                values.insert(
                    "mimalloc.peak_commit_bytes".to_owned(),
                    json!(stats.mimalloc_peak_commit_bytes),
                );
            }
            if stats.has_malloc_stats {
                values.insert("malloc.arena_bytes".to_owned(), json!(stats.malloc_arena_bytes));
                values.insert("malloc.allocated_bytes".to_owned(), json!(stats.malloc_allocated_bytes));
                values.insert("malloc.free_bytes".to_owned(), json!(stats.malloc_free_bytes));
                values.insert("malloc.mmap_bytes".to_owned(), json!(stats.malloc_mmap_bytes));
            }
        }

        collect_values(&mut values);

        let mut record = Map::new();
        record.insert("type".to_owned(), json!("sample"));
        record.insert("values".to_owned(), Value::Object(values));
        self.write_record(record);
    }

    fn write_record(&self, mut record: Map<String, Value>) {
        let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: This writes the time to `now`.
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut now) };
        let time_in_nanoseconds = now.tv_sec * 1_000_000_000 + now.tv_nsec;

        record.insert("time_ns".to_owned(), json!(time_in_nanoseconds));
        record.insert("process".to_owned(), json!(self.process_name));
        record.insert("pid".to_owned(), json!(std::process::id()));

        let mut line = Value::Object(record).to_string();
        line.push('\n');
        if let Err(error) = (&self.file).write_all(line.as_bytes()) {
            ak::warnln!("Could not write stats log '{}': {error}", self.path);
            // A partial timeline must not be mistaken for a successful measurement.
            std::process::exit(1);
        }
    }
}
