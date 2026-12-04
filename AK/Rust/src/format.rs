/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Output macros that drop a failed write, where the standard library's print macros panic.

use std::fmt;
use std::io::Write;

#[doc(hidden)]
pub fn write_to_stdout(arguments: fmt::Arguments<'_>) {
    let _ = std::io::stdout().write_fmt(arguments);
}

#[doc(hidden)]
pub fn write_to_stderr(arguments: fmt::Arguments<'_>) {
    let _ = std::io::stderr().write_fmt(arguments);
}

#[doc(hidden)]
pub fn write_debug_line(arguments: fmt::Arguments<'_>) {
    // NB: The line goes out in one write, so that the lines of the processes that share stderr do not run into each
    //     other.
    let mut line = fmt::format(arguments);
    line.push('\n');
    let _ = std::io::stderr().write_all(line.as_bytes());
}

/// Writes a line to stdout, and drops it if the write fails.
#[macro_export]
macro_rules! outln {
    () => {
        $crate::format::write_to_stdout(::std::format_args!("\n"))
    };
    ($($arg:tt)*) => {
        $crate::format::write_to_stdout(::std::format_args!("{}\n", ::std::format_args!($($arg)*)))
    };
}

/// Writes to stderr, and drops the output if the write fails.
#[macro_export]
macro_rules! warn {
    ($($arg:tt)*) => {
        $crate::format::write_to_stderr(::std::format_args!($($arg)*))
    };
}

/// Writes a line to stderr, and drops it if the write fails.
#[macro_export]
macro_rules! warnln {
    () => {
        $crate::format::write_to_stderr(::std::format_args!("\n"))
    };
    ($($arg:tt)*) => {
        $crate::format::write_to_stderr(::std::format_args!("{}\n", ::std::format_args!($($arg)*)))
    };
}

/// Writes a line of debug output to stderr, as `dbgln()` does, and drops it if the write fails.
#[macro_export]
macro_rules! dbgln {
    () => {
        $crate::format::write_debug_line(::std::format_args!(""))
    };
    ($($arg:tt)*) => {
        $crate::format::write_debug_line(::std::format_args!($($arg)*))
    };
}
