/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What is sent to the report server, and how its answers are read.

use ak::parse_ascii_digits;
use serde_json::{Map, Number, Value, json};

use super::diagnostics::CrashReportDiagnostics;
use super::{sha256, sha256_hex};
use crate::system_description::{REPORTED_SYSTEM_FIELDS, trim_whitespace};
use crate::web_extensions::extension_uuids::generate_uuid;

const CHALLENGE_ALGORITHM: &str = "sha256-seed-nonce-le-v1";
const MAXIMUM_CHALLENGE_TOKEN_LENGTH: usize = 4096;
const MAXIMUM_EXPECTED_WORK: u64 = 100_000_000;
/// A server that asks for more time cannot keep the user waiting for long.
const MAXIMUM_RETRY_DELAY_MS: u32 = 60_000;

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReportAttachmentKind {
    CrashDiagnostics,
    WebCompatDiagnostics,
    Screenshot,
}

pub struct Attachment<'a> {
    pub kind: ReportAttachmentKind,
    pub content: &'a [u8],
}

impl Attachment<'_> {
    fn id(&self) -> &'static str {
        match self.kind {
            ReportAttachmentKind::CrashDiagnostics | ReportAttachmentKind::WebCompatDiagnostics => "diagnostics",
            ReportAttachmentKind::Screenshot => "screenshot",
        }
    }

    fn name(&self) -> &'static str {
        match self.kind {
            ReportAttachmentKind::CrashDiagnostics => "crash-diagnostics.txt",
            ReportAttachmentKind::WebCompatDiagnostics => "webcompat-diagnostics.txt",
            ReportAttachmentKind::Screenshot => "screenshot.png",
        }
    }

    fn media_type(&self) -> &'static str {
        match self.kind {
            ReportAttachmentKind::CrashDiagnostics | ReportAttachmentKind::WebCompatDiagnostics => "text/plain",
            ReportAttachmentKind::Screenshot => "image/png",
        }
    }
}

pub struct BuildInformation<'a> {
    pub browser_name: &'a str,
    pub platform: &'a str,
    pub architecture: &'a str,
    pub git_commit: &'a str,
    pub build_configuration: &'a str,
}

pub struct Contents {
    kind: &'static str,
    client_version: String,
    build: String,
    fields: Vec<Value>,
}

/// The value of the first line of the report that has this name.
pub(super) fn report_line<'a>(report_text: &'a str, name: &str) -> &'a str {
    report_text
        .split('\n')
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(": "))
        .unwrap_or_default()
}

/// A number that is whole is sent as an integer.
pub(super) fn json_number(number: f64) -> Value {
    if number.fract() == 0.0 && number.abs() < 1e15 {
        return Value::from(number as i64);
    }
    Number::from_f64(number).map_or(Value::Null, Value::Number)
}

impl Contents {
    pub fn new(kind: &'static str, client_version: &str, build: &str) -> Self {
        Self {
            kind,
            client_version: client_version.to_owned(),
            build: build.to_owned(),
            fields: Vec::new(),
        }
    }

    pub fn add(&mut self, key: &str, kind: &str, value: impl Into<Value>) {
        let value: Value = value.into();
        self.fields
            .push(json!({ "key": key, "value": { "type": kind, "value": value } }));
    }

    /// Empty values are left out, as the server has nothing to show for them.
    fn add_nonempty(&mut self, key: &str, kind: &str, value: &str) {
        if !value.is_empty() {
            self.add(key, kind, value);
        }
    }

    pub fn add_text(&mut self, key: &str, value: &str) {
        self.add_nonempty(key, "text", value);
    }

    pub fn add_description(&mut self, description: &str) {
        self.add_nonempty("description", "multiline", description);
    }

    pub fn add_build_information(&mut self, build: &BuildInformation<'_>) {
        self.add_text("browser_name", build.browser_name);
        self.add_text("platform", build.platform);
        self.add_text("architecture", build.architecture);
        self.add_text("git_commit", build.git_commit);
        self.add_text("build_configuration", build.build_configuration);
    }

    /// From the lines that Application::describe_platform_features_for_report() wrote into a report's text.
    pub fn add_platform_features(&mut self, report_text: &str) {
        if let Ok(features @ Value::Array(_)) = serde_json::from_str(report_line(report_text, "Platform features")) {
            self.add("platform_features", "platform_features", features);
        }
        self.add_text("gpu_device", report_line(report_text, "GPU device"));
        self.add_text("gpu_driver", report_line(report_text, "GPU driver"));
    }

    /// From the lines that describe_system_for_report() wrote into a report's text.
    pub fn add_system_details(&mut self, report_text: &str) {
        for (name, key) in REPORTED_SYSTEM_FIELDS {
            self.add_text(key, report_line(report_text, name));
        }
    }

    pub fn into_manifest(self, attachments: &[Attachment<'_>]) -> String {
        let attachments: Vec<Value> = attachments
            .iter()
            .map(|attachment| {
                json!({
                    "id": attachment.id(),
                    "name": attachment.name(),
                    "media_type": attachment.media_type(),
                    "size": attachment.content.len(),
                    "sha256": sha256_hex(attachment.content),
                })
            })
            .collect();
        json!({
            "protocol": 1,
            "submission_id": generate_uuid(),
            "kind": self.kind,
            "client_version": self.client_version,
            "build": self.build,
            "fields": self.fields,
            "attachments": attachments,
        })
        .to_string()
    }
}

/// The manifest of a submission of the crash report with this text, which is its one attachment.
pub fn crash_report_manifest(text: &str, attached_text: &[u8], description: &str, url: &str) -> String {
    let diagnostics = CrashReportDiagnostics::parse(text);
    let header_or = |name: &str, fallback: &'static str| match diagnostics.header(name) {
        "" => fallback.to_owned(),
        value => value.to_owned(),
    };

    let mut contents = Contents::new(
        "crash",
        &header_or("Version", "Unknown Ladybird version"),
        &header_or("Build configuration", "Unknown build"),
    );
    contents.add_nonempty("stack", "stack_trace", &diagnostics.stack);
    contents.add_text("process", diagnostics.header("Process"));
    contents.add_build_information(&BuildInformation {
        browser_name: diagnostics.header("Browser"),
        platform: diagnostics.header("Platform"),
        architecture: diagnostics.header("Architecture"),
        git_commit: diagnostics.header("Git commit"),
        build_configuration: diagnostics.header("Build configuration"),
    });
    contents.add_text("cpp_compiler", diagnostics.header("C++ compiler"));
    if let Some((name, value)) = diagnostics.failure().filter(|(name, _)| *name != "Exit code") {
        contents.add_text("failure_reason", &format!("{name}: {value}"));
    }
    let (signal, exception) = (diagnostics.signal(), diagnostics.exception());
    contents.add_text("signal", signal.name);
    if let Some(number) = signal.number {
        contents.add("signal_number", "number", number);
    }
    contents.add_text("exception", exception.name);
    if let Some(code) = exception.number {
        contents.add("exception_code", "number", code);
    }
    contents.add_description(description);
    contents.add_text("url", url);
    contents.add_platform_features(text);
    contents.add_system_details(text);
    contents.into_manifest(&[Attachment {
        kind: ReportAttachmentKind::CrashDiagnostics,
        content: attached_text,
    }])
}

pub struct MultipartBody {
    pub content_type: String,
    pub body: Vec<u8>,
}

pub fn multipart_body(manifest: &[u8], attachments: &[Attachment<'_>]) -> MultipartBody {
    let boundary = format!("ladybird-{}", generate_uuid());
    let content_size: usize = attachments
        .iter()
        .map(|attachment| attachment.content.len() + 256)
        .sum();
    let mut body = Vec::with_capacity(manifest.len() + content_size + 256);
    let mut append_part = |disposition: &str, content_type: &str, content: &[u8]| {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; {disposition}\r\nContent-Type: {content_type}\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(content);
        body.extend_from_slice(b"\r\n");
    };

    append_part("name=\"manifest\"", "application/json", manifest);
    for attachment in attachments {
        let content_type = match attachment.media_type() {
            "text/plain" => "text/plain; charset=utf-8",
            media_type => media_type,
        };
        let disposition = format!("name=\"{}\"; filename=\"{}\"", attachment.id(), attachment.name());
        append_part(&disposition, content_type, attachment.content);
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());

    MultipartBody {
        content_type: format!("multipart/form-data; boundary={boundary}"),
        body,
    }
}

fn parse_json_object(text: &[u8]) -> Option<Map<String, Value>> {
    match serde_json::from_slice(text) {
        Ok(Value::Object(object)) => Some(object),
        _ => None,
    }
}

/// What the server is asked for a challenge with.
pub fn challenge_request(manifest: &[u8]) -> String {
    json!({ "manifest_digest": sha256_hex(manifest) }).to_string()
}

#[derive(Debug, Eq, PartialEq)]
pub struct Challenge {
    pub token: String,
    pub expected_work: u64,
}

impl Challenge {
    pub fn parse(response: &[u8]) -> Result<Self, &'static str> {
        let challenge = parse_json_object(response).ok_or("The report server sent an unreadable challenge.")?;
        if challenge.get("algorithm").and_then(Value::as_str) != Some(CHALLENGE_ALGORITHM) {
            return Err("Unsupported report challenge.");
        }

        let token = challenge.get("token").and_then(Value::as_str);
        let expected_work = challenge.get("expected_work").and_then(|work| {
            // JSON does not tell a whole number written with a fraction or an exponent from any other.
            let whole = |work: &f64| work.fract() == 0.0 && (0.0..=MAXIMUM_EXPECTED_WORK as f64).contains(work);
            work.as_u64()
                .or_else(|| work.as_f64().filter(whole).map(|work| work as u64))
        });
        match (token, expected_work) {
            (Some(token), Some(expected_work @ 1..=MAXIMUM_EXPECTED_WORK))
                if token.len() <= MAXIMUM_CHALLENGE_TOKEN_LENGTH =>
            {
                Ok(Self {
                    token: token.to_owned(),
                    expected_work,
                })
            }
            _ => Err("The report server supplied an invalid challenge."),
        }
    }
}

/// The nonce that proves the work, unless the search is cancelled first. `expected_work` is not zero.
pub fn solve_challenge(token: &[u8], expected_work: u64, is_cancelled: impl Fn() -> bool) -> Option<u64> {
    let mut candidate = [0u8; 40];
    candidate[..32].copy_from_slice(&sha256(token));
    let threshold = u64::MAX / expected_work;

    for nonce in 0..u64::MAX {
        if nonce % 4096 == 0 && is_cancelled() {
            return None;
        }
        candidate[32..].copy_from_slice(&nonce.to_le_bytes());
        let digest = sha256(&candidate);
        let prefix = digest
            .iter()
            .take(8)
            .fold(0, |prefix, &byte| prefix << 8 | u64::from(byte));
        if prefix <= threshold {
            return Some(nonce);
        }
    }
    None
}

/// Whether the server says that it took the report.
pub fn has_receipt(response: &[u8]) -> bool {
    parse_json_object(response)
        .and_then(|body| Some(!body.get("receipt")?.as_str()?.is_empty()))
        .unwrap_or(false)
}

/// The server says why it refused a request in an "error" member. It is shown to the user, so only a short line of
/// printable text is taken from it.
fn server_error_reason(body: &[u8]) -> Option<String> {
    const MAXIMUM_REASON_LENGTH: usize = 200;
    let response = parse_json_object(body)?;
    let reason = trim_whitespace(response.get("error")?.as_str()?);
    let is_shown = !reason.is_empty()
        && reason.len() <= MAXIMUM_REASON_LENGTH
        && reason.bytes().all(|byte| matches!(byte, 0x20..=0x7e));
    is_shown.then(|| reason.to_owned())
}

/// A response that refuses a request, and what to do about it.
#[derive(Debug, Eq, PartialEq)]
pub struct Refusal {
    pub message: String,
    pub is_transient: bool,
    pub retry_after_ms: Option<u32>,
}

impl Refusal {
    /// The activity names what was going on in the message.
    pub fn from_response(status: u32, activity: &str, retry_after: &str, body: &[u8]) -> Self {
        let reason = server_error_reason(body).map_or_else(String::new, |reason| format!(": {reason}"));
        Self {
            message: format!("Report server returned {status} while {activity}{reason}."),
            // The server would reject anything else again, so only these are worth another attempt. A conflict means the
            // challenge expired or was already used, which the fresh challenge of the next attempt resolves.
            is_transient: matches!(status, 408 | 409 | 429 | 500..=599),
            // Only a delay in seconds is honored. A date falls back to the regular delay between attempts.
            retry_after_ms: parse_ascii_digits::<u32>(trim_whitespace(retry_after).as_bytes(), 10)
                .map(|seconds| seconds.saturating_mul(1000).min(MAXIMUM_RETRY_DELAY_MS)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_manifest_holds_the_fields_of_a_crash() {
        let text = "Ladybird crash report, format 1\nProcess: ladybird-render\nVersion: 1.0\n\
                    Rust panic: oops\nTermination signal: SIGABRT\nTermination signal number: 6\n\
                    Platform features: [{\"name\":\"a\"}]\nDistribution: fedora\n\
                    \nNative stack (binary build ID, object address):\n#0 abcdef 0x1234\n";
        let manifest = crash_report_manifest(text, text.as_bytes(), "It broke", "");
        let manifest: Value = serde_json::from_str(&manifest).unwrap();
        assert_eq!(manifest["kind"], "crash");
        assert_eq!(manifest["client_version"], "1.0");
        assert_eq!(manifest["build"], "Unknown build");
        assert_eq!(manifest["attachments"][0]["name"], "crash-diagnostics.txt");
        assert_eq!(manifest["attachments"][0]["size"], text.len());
        assert_eq!(manifest["attachments"][0]["sha256"], sha256_hex(text.as_bytes()));

        let keys: Vec<_> = manifest["fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|field| &field["key"])
            .collect();
        assert_eq!(
            keys,
            [
                "stack",
                "process",
                "failure_reason",
                "signal",
                "signal_number",
                "description",
                "platform_features",
                "distribution"
            ]
        );
        assert_eq!(
            manifest["fields"][2]["value"],
            json!({ "type": "text", "value": "Rust panic: oops" })
        );
        assert_eq!(manifest["fields"][4]["value"], json!({ "type": "number", "value": 6 }));
        assert_eq!(manifest["fields"][6]["value"]["value"], json!([{ "name": "a" }]));
    }

    #[test]
    fn whole_numbers_are_sent_as_integers() {
        assert_eq!(json_number(1.0).to_string(), "1");
        assert_eq!(json_number(1.25).to_string(), "1.25");
    }

    #[test]
    fn a_challenge_that_cannot_be_solved_is_refused() {
        let challenge = |token: &str, expected_work: Value| {
            let response = json!({ "algorithm": CHALLENGE_ALGORITHM, "token": token, "expected_work": expected_work });
            Challenge::parse(response.to_string().as_bytes())
        };
        let expected = |expected_work| Challenge {
            token: "token".to_owned(),
            expected_work,
        };
        assert_eq!(challenge("token", json!(100)), Ok(expected(100)));
        assert_eq!(challenge("token", json!(100.0)), Ok(expected(100)));
        assert_eq!(
            challenge("token", json!(MAXIMUM_EXPECTED_WORK)),
            Ok(expected(MAXIMUM_EXPECTED_WORK))
        );
        for expected_work in [
            json!(0),
            json!(-1),
            json!(1.5),
            json!(MAXIMUM_EXPECTED_WORK + 1),
            json!("1"),
        ] {
            assert!(challenge("token", expected_work).is_err());
        }
        assert!(challenge(&"a".repeat(MAXIMUM_CHALLENGE_TOKEN_LENGTH), json!(1)).is_ok());
        assert!(challenge(&"a".repeat(MAXIMUM_CHALLENGE_TOKEN_LENGTH + 1), json!(1)).is_err());
        assert_eq!(Challenge::parse(b"{}"), Err("Unsupported report challenge."));
        assert!(Challenge::parse(b"not json").is_err());
    }

    #[test]
    fn a_solved_challenge_meets_the_threshold() {
        let nonce = solve_challenge(b"token", 100, || false).unwrap();
        let mut proof = sha256(b"token");
        proof.extend_from_slice(&nonce.to_le_bytes());
        let prefix = u64::from_be_bytes(sha256(&proof)[..8].try_into().unwrap());
        assert!(prefix <= u64::MAX / 100);
        assert_eq!(solve_challenge(b"token", 100, || true), None);
    }

    #[test]
    fn a_refusal_says_why_and_whether_to_try_again() {
        let refusal = Refusal::from_response(503, "sending the report", " 5 ", b"{\"error\":\" Too busy \"}");
        assert_eq!(
            refusal,
            Refusal {
                message: "Report server returned 503 while sending the report: Too busy.".to_owned(),
                is_transient: true,
                retry_after_ms: Some(5000),
            }
        );

        let refusal = Refusal::from_response(400, "requesting a challenge", "tomorrow", b"{\"error\":\"a\\nb\"}");
        assert_eq!(
            refusal.message,
            "Report server returned 400 while requesting a challenge."
        );
        assert!(!refusal.is_transient);
        assert_eq!(refusal.retry_after_ms, None);
        let long_wait = Refusal::from_response(429, "", "4294967295", b"");
        assert_eq!(long_wait.retry_after_ms, Some(MAXIMUM_RETRY_DELAY_MS));
    }

    #[test]
    fn only_a_receipt_says_that_a_report_arrived() {
        assert!(has_receipt(b"{\"receipt\":\"abc\"}"));
        assert!(!has_receipt(b"{\"receipt\":\"\"}"));
        assert!(!has_receipt(b"{}"));
        assert!(!has_receipt(b""));
    }
}
