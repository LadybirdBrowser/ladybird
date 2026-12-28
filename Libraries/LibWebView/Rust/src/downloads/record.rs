/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The records of downloads that can go on in the next run of the browser.

use std::collections::HashSet;
use std::path::PathBuf;

use ak::time::UnixDateTime;
use liburl_rust::{BasicParseOptions, Url, basic_parse};
use serde_json::{Value, json};

use super::ranges::RangeValidator;
use super::{
    Action, Download, DownloadCredentials, DownloadId, DownloadResponsePolicy, DownloadStatus, Downloads, Entry, Retry,
    SAVE_INTERVAL, SaveUrgency, Segment, Transfer, UNBOUNDED, files, last_offset,
};

#[derive(Clone, Debug)]
pub struct Record {
    pub id: i64,
    pub url: String,
    pub display_url: String,
    pub destination: PathBuf,
    pub temporary_path: PathBuf,
    pub total_size: i64,
    /// Empty if there is none.
    pub etag: String,
    pub last_modified: String,
    pub segments: String,
    pub created_time: UnixDateTime,
    pub can_restart_from_zero: bool,
    pub may_replace_destination: bool,
    pub credentials: DownloadCredentials,
    /// A redirect can change those of the download, but not these.
    pub retry_credentials: Option<DownloadCredentials>,
}

/// The first, last and next offset of a segment.
type Offsets = (u64, u64, u64);

#[derive(Clone, Copy)]
pub(super) enum Format {
    Original,
    WithPolicy(DownloadResponsePolicy),
}

impl Entry {
    // Older versions must not resume a download that needs a particular response policy
    // or a final move into subdirectories relative to the open downloads directory.
    // Nor may they resume one that leaves out credentials, as their requests always include them.
    pub(super) fn record_format(&self) -> Format {
        let policy = self.download.response_policy;
        let credentials = [
            self.transfer.as_ref().map(|transfer| transfer.credentials),
            self.retry.as_ref().map(|retry| retry.credentials),
        ];
        let includes_credentials = credentials
            .iter()
            .flatten()
            .all(|&credentials| credentials == DownloadCredentials::Include);
        if policy == DownloadResponsePolicy::Default
            && includes_credentials
            && self.temporary_directory == files::directory_of(&self.download.destination)
        {
            Format::Original
        } else {
            Format::WithPolicy(policy)
        }
    }
}

fn serialize_segments(segments: &[Offsets], format: Format) -> String {
    let segments = segments.iter();
    let segments = segments.map(|(start, end, next)| json!({ "start": start, "end": end, "next": next }));
    let segments = Value::from_iter(segments);
    let Format::WithPolicy(policy) = format else {
        return segments.to_string();
    };
    let policy = match policy {
        DownloadResponsePolicy::Default => "default",
        DownloadResponsePolicy::RequireContent => "requireContent",
        DownloadResponsePolicy::AllowErrors => "allowErrors",
    };
    json!({ "responsePolicy": policy, "segments": segments }).to_string()
}

/// Reads segments that follow one another from the start of the file, each with its next offset in it or right behind.
fn parse_segments(serialized: &str) -> Option<(Vec<Offsets>, DownloadResponsePolicy)> {
    let data: Value = serde_json::from_str(serialized).ok()?;
    let (segments, policy) = if data.is_array() {
        (&data, DownloadResponsePolicy::Default)
    } else {
        let policy = match data["responsePolicy"].as_str()? {
            "default" => DownloadResponsePolicy::Default,
            "requireContent" => DownloadResponsePolicy::RequireContent,
            "allowErrors" => DownloadResponsePolicy::AllowErrors,
            _ => return None,
        };
        (&data["segments"], policy)
    };
    let mut expected_start = 0;
    let segments = segments.as_array()?.iter().map(|segment| {
        let offset = |name| segment.get(name)?.as_u64();
        let (start, end, next) = (offset("start")?, offset("end")?, offset("next")?);
        let end_of_range = end.checked_add(1)?;
        let is_valid =
            start == expected_start && (start..end_of_range).contains(&end) && (start..=end_of_range).contains(&next);
        expected_start = end_of_range;
        is_valid.then_some((start, end, next))
    });
    segments
        .collect::<Option<Vec<_>>>()
        .filter(|segments| !segments.is_empty())
        .map(|segments| (segments, policy))
}

impl Record {
    /// The URL of the download, that of its requests, its size and its segments, if there is still what they say.
    fn check(&self, segments: Vec<Offsets>) -> Option<(Url, Url, u64, Vec<Offsets>)> {
        let total_size = u64::try_from(self.total_size).ok().filter(|&size| size > 0)?;
        let &(_, last_offset, _) = segments.last()?;
        // NB: The parser saw to the order of the segments.
        if last_offset != total_size - 1 {
            return None;
        }
        let parse = |url: &str| basic_parse(url, BasicParseOptions::new());
        let (url, effective_url) = (parse(&self.display_url)?, parse(&self.url)?);

        let highest_next_offset = segments.iter().map(|&(.., next)| next).max()?;
        let size = std::fs::metadata(&self.temporary_path).ok()?.len();
        (size >= highest_next_offset).then_some((url, effective_url, total_size, segments))
    }
}

impl Downloads {
    /// Takes the records of the last run. From here on, those of this one are kept.
    pub fn restore(&mut self, records: Vec<Record>, highest_id: u64) {
        self.keeps_records = true;
        self.next_download = self.next_download.max(highest_id.saturating_add(1));

        let mut directories = HashSet::new();
        for record in records {
            // NB: A record that a newer version wrote in a way that we do not know is left alone.
            let (Ok(id), Some((segments, policy))) = (u64::try_from(record.id), parse_segments(&record.segments))
            else {
                continue;
            };
            directories.insert(files::directory_of(&record.temporary_path).to_owned());
            if let Some(checked) = record.check(segments) {
                self.add_restored(DownloadId(id), record, policy, checked);
            } else {
                self.remove_record_without_entry(record.id, record.created_time);
                // NB: A file that cannot be removed is an orphan, which is removed later.
                std::fs::remove_file(&record.temporary_path).ok();
            }
        }
        // NB: These folders hold downloads that we just looked at. Other folders wait for their next download.
        self.remove_orphans(directories);
    }

    fn add_restored(
        &mut self,
        id: DownloadId,
        record: Record,
        response_policy: DownloadResponsePolicy,
        (url, effective_url, total_size, segments): (Url, Url, u64, Vec<Offsets>),
    ) {
        let segments = segments.into_iter();
        let segments = segments.map(|(start, end, next)| Segment::new(start, end, next, self.now));
        let some = |text: String| Some(text).filter(|text| !text.is_empty());
        let transfer = Transfer {
            can_issue_own_requests: true,
            can_restart_from_zero: record.can_restart_from_zero,
            may_replace_destination: record.may_replace_destination,
            credentials: record.credentials,
            is_restored: true,
            range_validator: Some(RangeValidator {
                etag: some(record.etag),
                last_modified: some(record.last_modified),
            }),
            ..Transfer::new(record.temporary_path, segments.collect())
        };
        let download = Download {
            id,
            is_private: false,
            private_session: None,
            redirected_url: (url.as_str() != effective_url.as_str()).then_some(effective_url),
            url,
            destination: record.destination,
            status: DownloadStatus::Paused,
            mime_type: String::new(),
            downloaded_size: transfer.downloaded_size(),
            total_size: Some(total_size),
            error: None,
            http_error_status: None,
            failed_to_save: false,
            response_policy,
            is_detached: false,
            can_resume: true,
            can_retry: false,
            bytes_per_second: None,
            is_waiting_to_retry: false,
            created_time: record.created_time,
        };
        self.actions.push_back(Action::Added(download.clone()));
        self.entries.push(Entry {
            temporary_directory: files::directory_of(&transfer.temporary_path).to_owned(),
            download,
            saved_creation_time: Some(record.created_time),
            transfer: Some(transfer),
            retry: record.retry_credentials.map(|credentials| Retry {
                credentials,
                may_replace_destination: record.may_replace_destination,
            }),
        });
    }

    pub(super) fn save(&mut self, id: DownloadId, urgency: SaveUrgency) {
        let now = self.now;
        let Some(index) = self.index_of(id).filter(|_| self.keeps_records) else {
            return;
        };
        let format = self.entries[index].record_format();
        let Entry {
            download,
            transfer: Some(transfer),
            retry,
            ..
        } = &mut self.entries[index]
        else {
            return;
        };
        if download.is_private || !download.can_resume || !download.status.is_active() {
            return;
        }
        let (Ok(record_id), Some(Ok(total_size))) = (i64::try_from(id.0), download.total_size.map(i64::try_from))
        else {
            return;
        };
        if urgency == SaveUrgency::Throttled
            && transfer
                .last_save
                .is_some_and(|last_save| now - last_save < SAVE_INTERVAL)
        {
            return;
        }
        transfer.last_save = Some(now);

        let segments = transfer.segments.iter();
        let mut segments: Vec<_> = segments
            .map(|segment| (segment.start_offset, segment.end_offset, segment.next_offset))
            .collect();
        segments.sort_unstable();
        // NB: The segment of a download that is not split has the whole file, even if its request is open-ended.
        if let [(_, end @ UNBOUNDED, _)] = &mut segments[..] {
            *end = last_offset(download.total_size);
        }

        let validator = transfer.range_validator.clone().unwrap_or_default();
        self.actions.push_back(Action::SaveRecord(Record {
            id: record_id,
            url: download.effective_url().as_str().to_owned(),
            display_url: download.url.as_str().to_owned(),
            destination: download.destination.clone(),
            temporary_path: transfer.temporary_path.clone(),
            total_size,
            etag: validator.etag.unwrap_or_default(),
            last_modified: validator.last_modified.unwrap_or_default(),
            segments: serialize_segments(&segments, format),
            created_time: download.created_time,
            can_restart_from_zero: transfer.can_restart_from_zero,
            may_replace_destination: transfer.may_replace_destination,
            credentials: transfer.credentials,
            retry_credentials: retry.map(|retry| retry.credentials),
        }));
    }

    // A clear can retry a failed deletion by looking at the download, except when
    // startup rejected it or the user already removed it from the list.
    pub(super) fn remove_record_without_entry(&mut self, id: i64, created_time: UnixDateTime) {
        if !self.host.try_remove_record(id) {
            self.pending_record_removals.push((id, created_time));
        }
    }

    pub(super) fn remove_record(&mut self, id: DownloadId) {
        if let Ok(id) = i64::try_from(id.0)
            && self.keeps_records
        {
            self.actions.push_back(Action::RemoveRecord(id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_have_their_format() {
        let segments = [(0, 2047, 1024), (2048, 4095, 2048)];
        let serialized = r#"[{"start":0,"end":2047,"next":1024},{"start":2048,"end":4095,"next":2048}]"#;
        assert_eq!(serialize_segments(&segments, Format::Original), serialized);
        let (parsed, policy) = parse_segments(serialized).unwrap();
        assert_eq!(parsed, segments);
        assert_eq!(policy, DownloadResponsePolicy::Default);
    }

    #[test]
    fn segments_that_make_no_sense_are_not_read() {
        for segments in [
            vec![(0, 2047, 1024), (1024, 4095, 2048)],
            vec![(0, 2047, 1024), (4096, 4095, 4096)],
            vec![(2047, 0, 0)],
            vec![(1, 4095, 1)],
            vec![(0, 2047, 4000)],
            vec![(2048, 4095, 1024)],
            vec![(0, u64::MAX, 0)],
            vec![],
        ] {
            assert_eq!(
                parse_segments(&serialize_segments(&segments, Format::Original)),
                None,
                "{segments:?}"
            );
        }
        for serialized in [
            "",
            "not json at all",
            r#"{"responsePolicy":"unknown","segments":[{"start":0,"end":1,"next":0}]}"#,
            "{}",
            "[1]",
            r#"[{"start":0,"end":1}]"#,
            r#"[{"start":0,"end":1,"next":-1}]"#,
            r#"[{"start":0,"end":1,"next":"0"}]"#,
            r#"[{"start":0,"end":1,"next":0.5}]"#,
        ] {
            assert_eq!(parse_segments(serialized), None, "{serialized}");
        }
    }
}
