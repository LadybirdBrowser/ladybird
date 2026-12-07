/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The debug output of the consoles of LibWeb, which goes through the dbgln() of AK, so that each line carries the
//! name and the process id of the process that wrote it.

use libjs_rust::api::{ConsoleLogLevel, Utf16View, escape_for_terminal};

unsafe extern "C" {
    /// Writes the UTF-8 line to the debug output with dbgln().
    fn web_html_write_debug_line(line: *const u8, length: usize);
}

/// Writes the line to the debug output, as dbgln() of C++ does.
pub(crate) fn write_debug_line(line: &str) {
    // SAFETY: The line is live UTF-8 for the duration of the call.
    unsafe { web_html_write_debug_line(line.as_ptr(), line.len()) };
}

/// Writes what the debug output shows of a message of a console, escaped for the terminal, with the prefix of its log
/// level.
pub(crate) fn output_debug_message(log_level: ConsoleLogLevel, output: Utf16View<'_>) {
    let prefix = match log_level {
        ConsoleLogLevel::Debug => "\x1b[32;1m(js debug)\x1b[0m",
        ConsoleLogLevel::Error => "\x1b[32;1m(js error)\x1b[0m",
        ConsoleLogLevel::Info => "\x1b[32;1m(js info)\x1b[0m",
        ConsoleLogLevel::Log => "\x1b[32;1m(js log)\x1b[0m",
        ConsoleLogLevel::Warn => "\x1b[32;1m(js warn)\x1b[0m",
        _ => "\x1b[32;1m(js)\x1b[0m",
    };
    write_debug_line(&format!("{prefix} {}", escape_for_terminal(&output.to_utf8())));
}
