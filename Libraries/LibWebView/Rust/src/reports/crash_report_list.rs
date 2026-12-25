/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The crash reports that wait for the user, as the crash reports page lists them: one row for each crash, however
//! often it happened.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use super::diagnostics::CrashReportDiagnostics;
use super::sha256_hex;

/// What the list needs to know about a report, which takes reading all of it to find out.
struct ReportSummary {
    signature: String,
    process: &'static str,
    crashed_at: Option<i64>,
}

/// A report that waits, and the choices made for it.
pub struct PendingReport<'a> {
    pub name: String,
    pub website: Option<String>,
    pub is_sending: bool,
    pub could_not_send: bool,
    pub failed_attempt: Option<FailedAttempt<'a>>,
}

pub struct FailedAttempt<'a> {
    pub description: &'a str,
    pub url: Option<&'a str>,
}

/// Keeps the summaries between listings. A saved report does not change, and the page lists all of them each time any
/// report does.
#[derive(Default)]
pub struct CrashReportList {
    summaries: HashMap<String, ReportSummary>,
}

fn plain_process_name(process: &str) -> &'static str {
    // NB: Reports saved before the processes were named after their executables use the former names.
    match process {
        "ladybird-gpu" | "Compositor" => "Graphics process",
        "ladybird-render" | "WebContent" => "Page",
        "ladybird-net" | "RequestServer" => "Network process",
        "ladybird-image" | "ImageDecoder" => "Image decoder",
        "ladybird-media" | "MediaServer" => "Media process",
        "ladybird-audio" | "AudioServer" => "Audio process",
        "ladybird-camera" => "Camera process",
        "ladybird-screen" => "Screen capture process",
        "ladybird-video" | "VideoDecoderServer" => "Video decoder",
        "ladybird-webrtc" | "WebRTCClient" => "WebRTC process",
        _ => "Ladybird",
    }
}

fn website_host(website: &str) -> Option<String> {
    let url = liburl_rust::basic_parse(website, liburl_rust::BasicParseOptions::new())?;
    url.serialized_host().map(str::to_owned)
}

impl CrashReportList {
    pub fn has_read(&self, name: &str) -> bool {
        self.summaries.contains_key(name)
    }

    /// Takes the text of a report, or nothing if it cannot be read. Such a report still counts as waiting, so it gets a
    /// row to delete it from.
    pub fn did_read(&mut self, name: &str, text: Option<&str>) {
        // Only a stack can show that two reports are the same crash, so every other report gets a row of its own.
        let summary = match text.map(CrashReportDiagnostics::parse) {
            None => ReportSummary {
                signature: name.to_owned(),
                process: "Unreadable report",
                crashed_at: None,
            },
            Some(diagnostics) => ReportSummary {
                signature: if diagnostics.has_native_stack() {
                    diagnostics.signature()
                } else {
                    name.to_owned()
                },
                process: plain_process_name(diagnostics.header("Process")),
                crashed_at: diagnostics.crashed_at(),
            },
        };
        self.summaries.insert(name.to_owned(), summary);
    }

    /// The rows of the page. The reports come newest first, so a row's first report is its last crash. Each of them was
    /// read before, and the list forgets every other report.
    pub fn rows(&mut self, reports: &[PendingReport<'_>]) -> Value {
        let names: HashSet<&str> = reports.iter().map(|report| report.name.as_str()).collect();
        self.summaries.retain(|name, _| names.contains(name.as_str()));

        let mut groups: Vec<(&ReportSummary, Vec<&PendingReport<'_>>)> = Vec::new();
        let mut group_indices = HashMap::new();
        for report in reports {
            let Some(summary) = self.summaries.get(&report.name) else {
                continue;
            };
            let index = *group_indices.entry(&summary.signature).or_insert_with(|| {
                groups.push((summary, Vec::new()));
                groups.len() - 1
            });
            groups[index].1.push(report);
        }
        groups.iter().map(|(summary, reports)| row(summary, reports)).collect()
    }
}

fn row(summary: &ReportSummary, reports: &[&PendingReport<'_>]) -> Value {
    let mut websites: Vec<&str> = Vec::new();
    let mut hosts: Vec<String> = Vec::new();
    for website in reports.iter().filter_map(|report| report.website.as_deref()) {
        if websites.contains(&website) {
            continue;
        }
        websites.push(website);
        if let Some(host) = website_host(website).filter(|host| !hosts.contains(host)) {
            hosts.push(host);
        }
    }

    // A row only names a site when that is the whole truth about the websites it would send.
    let process = match hosts.as_slice() {
        [] => summary.process.to_owned(),
        [host] => format!("{} on {host}", summary.process),
        hosts => format!("{} on {} websites", summary.process, hosts.len()),
    };

    let mut row = Map::new();
    row.insert("id".to_owned(), sha256_hex(summary.signature.as_bytes()).into());
    row.insert("process".to_owned(), process.into());
    if let Some(crashed_at) = summary.crashed_at {
        row.insert("lastCrashedAt".to_owned(), (crashed_at * 1000).into());
    }
    let attempts = || reports.iter().filter_map(|report| report.failed_attempt.as_ref());
    let Value::Object(rest) = json!({
        "names": reports.iter().map(|report| report.name.as_str()).collect::<Vec<_>>(),
        "websites": websites,
        // In the order of the names, so that the page can tell which reports a ticked website belongs to.
        "websiteOfEachReport": reports.iter().map(|report| report.website.as_deref()).collect::<Vec<_>>(),
        // A page opened after a failed attempt starts from the choices that were made for it.
        "note": attempts().map(|attempt| attempt.description).find(|note| !note.is_empty()).unwrap_or_default(),
        "includedWebsites": attempts().filter_map(|attempt| attempt.url).collect::<Vec<_>>(),
        "isSending": reports.iter().any(|report| report.is_sending),
        "couldNotSend": reports.iter().any(|report| report.could_not_send),
    }) else {
        unreachable!("the literal is an object");
    };
    row.extend(rest);
    Value::Object(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending<'a>(name: &str, website: Option<&str>) -> PendingReport<'a> {
        PendingReport {
            name: name.to_owned(),
            website: website.map(str::to_owned),
            is_sending: false,
            could_not_send: false,
            failed_attempt: None,
        }
    }

    fn crash(process: &str, address: &str) -> String {
        format!(
            "Ladybird crash report, format 1\nProcess: {process}\nCrashed at: 2026-10-01T12:34:56Z\n\n\
             Native stack (binary build ID, object address):\n#0 abcdef {address}\n"
        )
    }

    #[test]
    fn reports_of_the_same_crash_share_a_row() {
        let mut list = CrashReportList::default();
        assert!(!list.has_read("a"));
        list.did_read("a", Some(&crash("ladybird-render", "0x1")));
        list.did_read("b", Some(&crash("ladybird-gpu", "0x1")));
        list.did_read("c", Some(&crash("ladybird-render", "0x1")));
        list.did_read("d", None);
        assert!(list.has_read("a"));

        let mut first = pending("a", Some("https://example.com/1"));
        first.is_sending = true;
        let mut last = pending("c", Some("https://example.com/2"));
        last.could_not_send = true;
        last.failed_attempt = Some(FailedAttempt {
            description: "It broke",
            url: Some("https://example.com/2"),
        });
        let rows = list.rows(&[first, pending("b", None), last, pending("d", None)]);

        assert_eq!(rows.as_array().unwrap().len(), 3);
        assert_eq!(rows[0]["process"], "Page on example.com");
        assert_eq!(rows[0]["lastCrashedAt"], 1_790_858_096_000_i64);
        assert_eq!(rows[0]["names"], json!(["a", "c"]));
        assert_eq!(
            rows[0]["websites"],
            json!(["https://example.com/1", "https://example.com/2"])
        );
        assert_eq!(rows[0]["note"], "It broke");
        assert_eq!(rows[0]["includedWebsites"], json!(["https://example.com/2"]));
        assert_eq!(rows[0]["isSending"], true);
        assert_eq!(rows[0]["couldNotSend"], true);
        assert_eq!(rows[1]["process"], "Graphics process");
        assert_eq!(rows[1]["websiteOfEachReport"], json!([null]));
        assert_eq!(rows[1]["note"], "");
        assert_eq!(rows[2]["process"], "Unreadable report");
        assert_eq!(rows[2].get("lastCrashedAt"), None);
    }

    #[test]
    fn a_row_counts_its_websites_when_there_are_several() {
        let mut list = CrashReportList::default();
        for name in ["a", "b"] {
            list.did_read(name, Some(&crash("WebContent", "0x1")));
        }
        let rows = list.rows(&[
            pending("a", Some("https://example.com/")),
            pending("b", Some("https://example.org/")),
        ]);
        assert_eq!(rows[0]["process"], "Page on 2 websites");
    }

    #[test]
    fn reports_without_a_stack_have_rows_of_their_own_and_reports_that_are_gone_are_forgotten() {
        let mut list = CrashReportList::default();
        for name in ["a", "b"] {
            list.did_read(name, Some("Ladybird crash report, format 1\nProcess: ladybird-net\n"));
        }
        let rows = list.rows(&[pending("a", None), pending("b", None)]);
        assert_eq!(rows.as_array().unwrap().len(), 2);
        assert_eq!(rows[0]["process"], "Network process");

        list.rows(&[pending("b", None)]);
        assert!(!list.has_read("a"));
        assert!(list.has_read("b"));
    }
}
