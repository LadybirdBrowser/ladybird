/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The parsed form of a saved crash report's text. The review and the submission use the same parse, so what is sent is
//! what the user was shown.

use ak::parse_ascii_digits;
use ak::time::days_since_epoch;

use super::ReportDetail;
use crate::system_description::{REPORTED_SYSTEM_FIELDS, trim_whitespace};

const STACK_HEADING: &str = "Native stack (binary build ID, object address):\n";
const PARTIAL_STACK_NOTE: &str = "Stacks may be partial.";

const FAILURE_HEADERS: [&str; 4] = ["Verification failed", "Assertion failed", "Rust panic", "Exit code"];

/// A signal with its number, or an exception with its code.
#[derive(Debug, Default)]
pub struct Cause<'a> {
    pub name: &'a str,
    pub number: Option<u64>,
}

#[derive(Debug, Default)]
pub struct CrashReportDiagnostics<'a> {
    headers: Vec<(&'a str, String)>,
    pub stack: String,
}

/// The time of the crash, written as "2026-10-01T12:34:56Z", in seconds since the Unix epoch.
fn parse_crash_time(text: &str) -> Option<i64> {
    const PATTERN: &[u8] = b"####-##-##T##:##:##Z";
    let bytes = text.as_bytes();
    let matches_pattern = bytes.len() == PATTERN.len()
        && bytes.iter().zip(PATTERN).all(|(byte, expected)| match expected {
            b'#' => byte.is_ascii_digit(),
            _ => byte == expected,
        });
    if !matches_pattern {
        return None;
    }

    let part = |start: usize, length: usize| parse_ascii_digits::<u32>(&bytes[start..start + length], 10);
    let (year, month, day) = (part(0, 4)?, part(5, 2)?, part(8, 2)?);
    let (hour, minute, second) = (part(11, 2)?, part(14, 2)?, part(17, 2)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let days = days_since_epoch(i64::from(year), month, i64::from(day));
    Some(((days * 24 + i64::from(hour)) * 60 + i64::from(minute)) * 60 + i64::from(second))
}

impl<'a> CrashReportDiagnostics<'a> {
    pub fn parse(text: &'a str) -> Self {
        let stack_start = text.find(STACK_HEADING);
        let mut headers: Vec<(&str, String)> = Vec::new();

        // The first line names the format rather than a field.
        for line in text[..stack_start.unwrap_or(text.len())].split('\n').skip(1) {
            match line.split_once(':') {
                // The first colon separates the two, so a name never contains one but a value may.
                Some((name, value)) if !name.is_empty() => headers.push((name, trim_whitespace(value).to_owned())),
                // A value that wrapped onto its own line belongs to the field above it.
                _ => {
                    if let Some((_, previous)) = headers.last_mut()
                        && !trim_whitespace(line).is_empty()
                    {
                        previous.push('\n');
                        previous.push_str(line);
                    }
                }
            }
        }

        let stack = stack_start.map_or_else(String::new, |start| {
            let lines: Vec<_> = text[start..]
                .split('\n')
                .filter(|line| trim_whitespace(line) != PARTIAL_STACK_NOTE)
                .collect();
            trim_whitespace(&lines.join("\n")).to_owned()
        });
        Self { headers, stack }
    }

    /// The first value under this name, or an empty string when the report has no such line.
    pub fn header(&self, name: &str) -> &str {
        self.headers
            .iter()
            .find(|(header, _)| *header == name)
            .map_or("", |(_, value)| value)
    }

    /// Absent when the report does not say when it was written, or says it in a form that cannot be read.
    pub fn crashed_at(&self) -> Option<i64> {
        parse_crash_time(self.header("Crashed at"))
    }

    pub fn signal(&self) -> Cause<'_> {
        self.cause(["Termination signal", "Captured signal"], "number", |number| {
            parse_ascii_digits(trim_whitespace(number).as_bytes(), 10)
        })
    }

    pub fn exception(&self) -> Cause<'_> {
        self.cause(["Termination exception", "Captured exception"], "code", |code| {
            parse_ascii_digits(code.strip_prefix("0x")?.as_bytes(), 16)
        })
    }

    fn cause(&self, headers: [&str; 2], number_name: &str, parse_number: fn(&str) -> Option<u64>) -> Cause<'_> {
        headers
            .into_iter()
            .find(|header| !self.header(header).is_empty())
            .map_or_else(Cause::default, |header| Cause {
                name: self.header(header),
                number: parse_number(self.header(&format!("{header} {number_name}"))),
            })
    }

    /// Whether the report has frames with addresses, which are what can tell one crash from another.
    pub fn has_native_stack(&self) -> bool {
        self.stack.contains(" 0x")
    }

    /// What the crash has in common with every other crash of the same bug: the process, how it failed and where.
    pub fn signature(&self) -> String {
        let mut signature = format!("{}\n", self.header("Process"));
        for name in FAILURE_HEADERS {
            signature += &format!("{}\n", self.header(name));
        }
        signature += &format!("{}\n", self.signal().name);
        let exception = self.exception();
        if !exception.name.is_empty() {
            signature += exception.name;
            if let Some(code) = exception.number {
                signature += &format!(" {code:#x}");
            }
            signature.push('\n');
        }
        signature + &self.stack
    }

    /// The first way in which the process says it failed, by the name of its line.
    pub fn failure(&self) -> Option<(&'static str, &str)> {
        FAILURE_HEADERS
            .into_iter()
            .map(|name| (name, self.header(name)))
            .find(|(_, value)| !value.is_empty())
    }

    /// The fields that tell crashes apart, as the review shows them.
    pub fn details(&self) -> Vec<ReportDetail> {
        // A signal or an exception reads best as its name followed by its number.
        let cause = |name: &'static str, number_name: &str| {
            let number = self.header(&format!("{name} {number_name}"));
            match self.header(name) {
                value if value.is_empty() || number.is_empty() => ReportDetail::text(name, value),
                value => ReportDetail::text(name, format!("{value} ({number})")),
            }
        };
        let header = |name: &'static str| ReportDetail::text(name, self.header(name));

        let mut details = Vec::new();
        details.extend(self.failure().map(|(name, value)| ReportDetail::code(name, value)));
        details.extend([
            cause("Termination signal", "number"),
            cause("Termination exception", "code"),
            ReportDetail::code("Ladybird version", self.header("Version")),
            header("Platform"),
            header("Process"),
            header("Architecture"),
        ]);
        details.extend(REPORTED_SYSTEM_FIELDS.map(|(name, _)| header(name)));
        details.extend([
            ReportDetail::code("Git commit", self.header("Git commit")),
            header("Sandbox"),
        ]);
        details.retain(|detail| !detail.value.is_empty());
        details
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(lines: &str) -> String {
        format!("Ladybird crash report, format 1\n{lines}")
    }

    #[test]
    fn named_lines_are_read_in_order() {
        let text = report("Process: ladybird-render\nVersion: 1.0\nPlatform: macOS\n");
        let diagnostics = CrashReportDiagnostics::parse(&text);
        assert_eq!(diagnostics.headers.len(), 3);
        assert_eq!(diagnostics.headers[0], ("Process", "ladybird-render".to_owned()));
        assert_eq!(diagnostics.headers[2].0, "Platform");
        assert_eq!(diagnostics.header("Version"), "1.0");

        // The first line names the format rather than a field.
        assert_eq!(diagnostics.header("Ladybird crash report, format 1"), "");
        assert_eq!(diagnostics.header("Architecture"), "");
    }

    #[test]
    fn a_value_may_contain_colons() {
        let text = report("Verification failed: value != 0 at Services/WebContent/Foo.cpp:123\n");
        assert_eq!(
            CrashReportDiagnostics::parse(&text).header("Verification failed"),
            "value != 0 at Services/WebContent/Foo.cpp:123"
        );
    }

    #[test]
    fn a_wrapped_value_belongs_to_the_field_above_it() {
        let text = report("Build options: first\n    second\nProcess: ladybird-render\n");
        let diagnostics = CrashReportDiagnostics::parse(&text);
        assert_eq!(diagnostics.headers.len(), 2);
        assert_eq!(diagnostics.header("Build options"), "first\n    second");
        assert_eq!(diagnostics.header("Process"), "ladybird-render");
    }

    #[test]
    fn a_signal_has_a_name_and_a_number() {
        let signal = |lines: &str| {
            let text = report(lines);
            let diagnostics = CrashReportDiagnostics::parse(&text);
            let Cause { name, number } = diagnostics.signal();
            (name.to_owned(), number)
        };
        assert_eq!(
            signal("Termination signal: SIGSEGV\nTermination signal number: 11\n"),
            ("SIGSEGV".to_owned(), Some(11))
        );
        assert_eq!(
            signal("Termination signal: SIGSEGV\nTermination signal number: not a number\n"),
            ("SIGSEGV".to_owned(), None)
        );
        assert_eq!(
            signal("Exit code: 3\nCaptured signal: SIGABRT\nCaptured signal number: 6\n"),
            ("SIGABRT".to_owned(), Some(6))
        );
        // A termination signal is preferred over a captured one.
        assert_eq!(
            signal(
                "Termination signal: SIGSEGV\nTermination signal number: 11\n\
                 Captured signal: SIGABRT\nCaptured signal number: 6\n"
            ),
            ("SIGSEGV".to_owned(), Some(11))
        );
    }

    #[test]
    fn an_exception_has_a_name_and_a_code() {
        let text = report(
            "Termination exception: EXCEPTION_ACCESS_VIOLATION\nTermination exception code: 0xc0000005\n\
             Captured exception: EXCEPTION_ILLEGAL_INSTRUCTION\nCaptured exception code: 0xc000001d\n",
        );
        let diagnostics = CrashReportDiagnostics::parse(&text);
        assert_eq!(diagnostics.exception().name, "EXCEPTION_ACCESS_VIOLATION");
        assert_eq!(diagnostics.exception().number, Some(0xc000_0005));
        assert_eq!(diagnostics.signal().name, "");

        let text = report(
            "Exit code: 3\nCaptured exception: EXCEPTION_STACK_OVERFLOW\nCaptured exception code: not a number\n",
        );
        let diagnostics = CrashReportDiagnostics::parse(&text);
        assert_eq!(diagnostics.exception().name, "EXCEPTION_STACK_OVERFLOW");
        assert_eq!(diagnostics.exception().number, None);
    }

    #[test]
    fn crashes_with_different_exceptions_have_different_signatures() {
        let signature = |exception: &str, code: &str| {
            let text = report(&format!(
                "Process: ladybird-render\nTermination exception: {exception}\nTermination exception code: {code}\n\
                 \n{STACK_HEADING}#0 abcdef 0x1234\n"
            ));
            CrashReportDiagnostics::parse(&text).signature()
        };
        let access_violation = signature("EXCEPTION_ACCESS_VIOLATION", "");
        assert_ne!(access_violation, signature("EXCEPTION_STACK_OVERFLOW", ""));
        assert_eq!(access_violation, signature("EXCEPTION_ACCESS_VIOLATION", ""));
        assert_ne!(signature("unknown", "0xe06d7363"), signature("unknown", "0xc0000602"));
    }

    #[test]
    fn the_time_of_the_crash_is_read_from_the_report() {
        let crashed_at = |time: &str| {
            let text = report(&format!("Crashed at: {time}\n"));
            CrashReportDiagnostics::parse(&text).crashed_at()
        };
        assert_eq!(crashed_at("2026-10-01T12:34:56Z"), Some(1_790_858_096));
        for time in [
            "",
            "yesterday",
            "2026-10-01 12:34:56",
            "2026-10-01T12:34:56",
            "2026-13-01T12:34:56Z",
            "2026-10-32T12:34:56Z",
            "2026-10-01T24:00:00Z",
            "2026-10-01T12:60:00Z",
            "2026-10-01T12:34:60Z",
            "2026-10-01T12:34:5xZ",
        ] {
            assert_eq!(crashed_at(time), None, "{time}");
        }
        let text = report("Process: ladybird-render\n");
        assert_eq!(CrashReportDiagnostics::parse(&text).crashed_at(), None);
    }

    #[test]
    fn the_stack_keeps_its_heading_and_drops_the_note_about_partial_stacks() {
        let text = report(&format!(
            "Process: ladybird-render\n\n{STACK_HEADING}#0 a1b2c3 0x1000 first::symbol + 0x10\n\
             #1 d4e5f6 0x2000\n\nStacks may be partial.\n"
        ));
        let diagnostics = CrashReportDiagnostics::parse(&text);
        assert_eq!(diagnostics.headers.len(), 1);
        assert_eq!(
            diagnostics.stack,
            format!("{STACK_HEADING}#0 a1b2c3 0x1000 first::symbol + 0x10\n#1 d4e5f6 0x2000")
        );
    }

    #[test]
    fn a_report_without_a_stack_section_still_reads_its_fields() {
        let text =
            report("Process: ladybird-render\nUnavailable: the process exited without a captured native stack.\n");
        let diagnostics = CrashReportDiagnostics::parse(&text);
        assert_eq!(diagnostics.header("Process"), "ladybird-render");
        assert!(diagnostics.stack.is_empty());

        let empty = CrashReportDiagnostics::parse("");
        assert!(empty.headers.is_empty() && empty.stack.is_empty() && empty.signal().name.is_empty());
    }

    #[test]
    fn only_frames_with_addresses_count_as_a_native_stack() {
        let has_native_stack = |text: &str| CrashReportDiagnostics::parse(text).has_native_stack();
        assert!(has_native_stack(&format!("{STACK_HEADING}#0 abcdef 0x1234\n")));
        assert!(!has_native_stack(&format!("{STACK_HEADING}#0 unavailable\n")));
        assert!(!has_native_stack(&format!(
            "{STACK_HEADING}Unavailable: the process exited without a captured native stack.\n"
        )));
        assert!(!has_native_stack("Process: ladybird-render\n"));
    }
}
