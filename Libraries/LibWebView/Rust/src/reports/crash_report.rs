/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Writes the text of a crash report from what a process recorded as it crashed. The record is a file that the crashed
//! process wrote, so nothing in it is trusted to be printable, or to be there at all.

use std::fmt::Write;

use ak::time::civil_from_days;

/// An address in a binary, which a frame of the stack returns to or a register holds.
#[derive(Clone, Copy, Debug, Default)]
pub struct Frame<'a> {
    /// Whether the lengths in the record make sense.
    pub is_valid: bool,
    /// The build ID, or nothing if the binary is not known.
    pub binary: &'a [u8],
    pub address: u64,
    pub description: &'a [u8],
}

#[derive(Clone, Copy, Debug)]
pub struct ModuleFile<'a> {
    pub binary: &'a [u8],
    pub path: &'a [u8],
    /// Only Windows has them.
    pub symbol_server_keys: Option<SymbolServerKeys<'a>>,
}

/// What a symbol server for Windows needs to find a binary or its PDB, besides the binary's name and build ID.
#[derive(Clone, Copy, Debug)]
pub struct SymbolServerKeys<'a> {
    pub timestamp: u32,
    pub image_size: u32,
    /// Empty if the binary was linked without a PDB.
    pub pdb_name: &'a [u8],
}

/// Only a file's name goes into the report, never the directories it is installed in.
fn reportable_file_name(path: &[u8]) -> Option<&str> {
    let name = path.rsplit(|&byte| byte == b'/').next()?;
    let is_reported = (1..=128).contains(&name.len()) && name.iter().all(|&byte| is_printable(byte) && byte != b'\\');
    std::str::from_utf8(name).ok().filter(|_| is_reported)
}

/// The registers of the thread that a fatal signal stopped.
#[derive(Clone, Copy, Debug)]
pub struct SignalContext<'a> {
    pub program_counter: Frame<'a>,
    pub return_address: Frame<'a>,
    /// The return address was only found on the stack.
    pub return_address_is_candidate: bool,
    pub fault_address: Option<u64>,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TerminationKind {
    Unknown,
    ExitCode,
    Signal,
    Exception,
}

/// What a crash handler recorded before the process ended.
#[derive(Debug, Default)]
pub struct CapturedCrash<'a> {
    /// The signal, or the exception on Windows. Zero if there was neither.
    pub signal: i32,
    pub code: i32,
    pub context: Option<SignalContext<'a>>,
    /// One of the values of Core::CrashReportData::FailureKind, which never change.
    pub failure_kind: u32,
    pub failure_message: &'a [u8],
    pub failure_message_is_truncated: bool,
    pub executable: Option<&'a [u8]>,
}

#[derive(Debug)]
pub struct Crash<'a> {
    pub browser_name: &'a str,
    pub process: &'a str,
    /// In seconds since the Unix epoch.
    pub crashed_at: i64,
    /// The lines about the build and the system that crashed.
    pub description: &'a str,
    /// The lines about the platform features, or nothing if the process has none.
    pub platform_features: &'a str,
    /// The devices that the compositor recorded, by the name of their line.
    pub devices: [(&'static str, &'a [u8]); 3],
    pub termination_kind: TerminationKind,
    pub termination_value: i32,
    pub captured: Option<CapturedCrash<'a>>,
    pub stack: Vec<Frame<'a>>,
    pub module_files: Vec<ModuleFile<'a>>,
}

fn signal_name(signal: i32) -> &'static str {
    const USES_LINUX_NUMBERS: bool = cfg!(any(target_os = "linux", target_os = "android"));
    match signal {
        4 => "SIGILL",
        5 => "SIGTRAP",
        6 => "SIGABRT",
        8 => "SIGFPE",
        9 => "SIGKILL",
        11 => "SIGSEGV",
        7 if USES_LINUX_NUMBERS => "SIGBUS",
        31 if USES_LINUX_NUMBERS => "SIGSYS",
        10 if !USES_LINUX_NUMBERS => "SIGBUS",
        12 if !USES_LINUX_NUMBERS => "SIGSYS",
        _ => "unknown",
    }
}

fn exception_name(code: u32) -> &'static str {
    match code {
        0x4000_0015 => "STATUS_FATAL_APP_EXIT",
        0x8000_0002 => "EXCEPTION_DATATYPE_MISALIGNMENT",
        0x8000_0003 => "EXCEPTION_BREAKPOINT",
        0x8000_0004 => "EXCEPTION_SINGLE_STEP",
        0xc000_0005 => "EXCEPTION_ACCESS_VIOLATION",
        0xc000_0006 => "EXCEPTION_IN_PAGE_ERROR",
        0xc000_0008 => "EXCEPTION_INVALID_HANDLE",
        0xc000_001d => "EXCEPTION_ILLEGAL_INSTRUCTION",
        0xc000_0025 => "EXCEPTION_NONCONTINUABLE_EXCEPTION",
        0xc000_0026 => "EXCEPTION_INVALID_DISPOSITION",
        0xc000_008c => "EXCEPTION_ARRAY_BOUNDS_EXCEEDED",
        0xc000_008d => "EXCEPTION_FLT_DENORMAL_OPERAND",
        0xc000_008e => "EXCEPTION_FLT_DIVIDE_BY_ZERO",
        0xc000_008f => "EXCEPTION_FLT_INEXACT_RESULT",
        0xc000_0090 => "EXCEPTION_FLT_INVALID_OPERATION",
        0xc000_0091 => "EXCEPTION_FLT_OVERFLOW",
        0xc000_0092 => "EXCEPTION_FLT_STACK_CHECK",
        0xc000_0093 => "EXCEPTION_FLT_UNDERFLOW",
        0xc000_0094 => "EXCEPTION_INT_DIVIDE_BY_ZERO",
        0xc000_0095 => "EXCEPTION_INT_OVERFLOW",
        0xc000_0096 => "EXCEPTION_PRIV_INSTRUCTION",
        0xc000_00fd => "EXCEPTION_STACK_OVERFLOW",
        0xc000_0374 => "STATUS_HEAP_CORRUPTION",
        0xc000_0409 => "STATUS_STACK_BUFFER_OVERRUN",
        _ => "unknown",
    }
}

fn failure_name(kind: u32) -> Option<&'static str> {
    match kind {
        1 => Some("Verification failed"),
        2 => Some("Assertion failed"),
        3 => Some("Rust panic"),
        4 => Some("Sandbox violation"),
        5 => Some("Main returned error"),
        6 => Some("Unexpected error"),
        _ => None,
    }
}

/// The text with a question mark for every byte that is not printable ASCII.
fn printable(text: &[u8]) -> String {
    text.iter()
        .map(|&byte| if is_printable(byte) { char::from(byte) } else { '?' })
        .collect()
}

fn is_printable(byte: u8) -> bool {
    matches!(byte, 0x20..=0x7e)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl Frame<'_> {
    fn describe(&self) -> String {
        if !self.is_valid {
            return "unavailable".to_owned();
        }
        let mut text = if self.binary.is_empty() {
            "unavailable".to_owned()
        } else {
            format!("{} {:#x}", hex(self.binary), self.address)
        };
        if !self.description.is_empty() {
            text.push(' ');
            text += &printable(self.description);
        }
        text
    }
}

fn format_crash_time(seconds: i64) -> String {
    const SECONDS_PER_DAY: i64 = 24 * 60 * 60;
    let (year, month, day) = civil_from_days(seconds.div_euclid(SECONDS_PER_DAY));
    let second_of_day = seconds.rem_euclid(SECONDS_PER_DAY);
    let (hour, minute, second) = (second_of_day / 3600, second_of_day / 60 % 60, second_of_day % 60);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

impl Crash<'_> {
    /// The text that `CrashReportDiagnostics` reads.
    pub fn write_report(&self) -> String {
        let mut report = String::new();
        self.write_to(&mut report).expect("a string takes any text");
        report
    }

    fn write_to(&self, report: &mut String) -> std::fmt::Result {
        writeln!(report, "{} crash report, format 1", self.browser_name)?;
        writeln!(report, "Process: {}", self.process)?;
        writeln!(report, "Crashed at: {}", format_crash_time(self.crashed_at))?;
        report.push_str(self.description);
        // A process without features says so, which tells it apart from a report written before there were any.
        report.push_str(match self.platform_features {
            "" => "Platform features: []\n",
            platform_features => platform_features,
        });
        for (name, device) in self.devices.iter().filter(|(_, device)| !device.is_empty()) {
            writeln!(report, "{name}: {}", printable(device))?;
        }

        let value = self.termination_value;
        match self.termination_kind {
            TerminationKind::Unknown => {}
            TerminationKind::ExitCode => writeln!(report, "Exit code: {value}")?,
            TerminationKind::Signal => {
                writeln!(report, "Termination signal: {}", signal_name(value))?;
                writeln!(report, "Termination signal number: {value}")?;
            }
            TerminationKind::Exception => {
                let code = value.cast_unsigned();
                writeln!(report, "Termination exception: {}", exception_name(code))?;
                writeln!(report, "Termination exception code: {code:#x}")?;
            }
        }
        if let Some(captured) = &self.captured {
            captured.write_to(report)?;
        }

        report.push_str("\nNative stack (binary build ID, object address):\n");
        for (index, frame) in self.stack.iter().enumerate() {
            writeln!(report, "#{index} {}", frame.describe())?;
        }
        if self.stack.is_empty() {
            report.push_str("Unavailable: the process exited without a captured native stack.\n");
        }
        self.write_modules_to(report)?;
        report.push_str("\nStacks may be partial.\n");
        Ok(())
    }

    fn write_modules_to(&self, report: &mut String) -> std::fmt::Result {
        let context = self.captured.as_ref().and_then(|captured| captured.context.as_ref());
        let registers = context.map(|context| [&context.program_counter, &context.return_address]);
        let mut modules: Vec<&ModuleFile<'_>> = Vec::new();
        for frame in registers.into_iter().flatten().chain(&self.stack) {
            if !frame.is_valid || frame.binary.is_empty() || modules.iter().any(|file| file.binary == frame.binary) {
                continue;
            }
            modules.extend(self.module_files.iter().find(|file| file.binary == frame.binary));
        }

        if !modules.is_empty() {
            report.push_str("\nModules (binary build ID, file name):\n");
        }
        for module in &modules {
            writeln!(
                report,
                "{} {}",
                hex(module.binary),
                reportable_file_name(module.path).unwrap_or("unavailable")
            )?;
        }

        let mut heading = "\nSymbol server keys (binary build ID, binary timestamp and size, PDB name):\n";
        for module in modules {
            let Some(keys) = &module.symbol_server_keys else {
                continue;
            };
            report.push_str(std::mem::take(&mut heading));
            // Symbol servers write the timestamp and the size in this form, without a separator.
            writeln!(
                report,
                "{} {:08X}{:x} {}",
                hex(module.binary),
                keys.timestamp,
                keys.image_size,
                reportable_file_name(keys.pdb_name).unwrap_or("unavailable")
            )?;
        }
        Ok(())
    }
}

impl CapturedCrash<'_> {
    fn write_to(&self, report: &mut String) -> std::fmt::Result {
        if cfg!(windows) {
            self.write_exception_to(report)?;
        } else if self.signal != 0 {
            writeln!(report, "Captured signal: {}", signal_name(self.signal))?;
            writeln!(report, "Captured signal number: {}", self.signal)?;
            writeln!(report, "Signal code: {}", self.code)?;
        }

        if let Some(context) = &self.context {
            if let Some(fault_address) = context.fault_address
                && matches!(signal_name(self.signal), "SIGSEGV" | "SIGBUS")
            {
                writeln!(report, "Fault address: {fault_address:#x}")?;
            }
            writeln!(report, "Program counter: {}", context.program_counter.describe())?;
            let name = if context.return_address_is_candidate {
                "Return address candidate"
            } else {
                "Return address"
            };
            writeln!(report, "{name}: {}", context.return_address.describe())?;
        }

        if let Some(name) = failure_name(self.failure_kind) {
            let note = if self.failure_message_is_truncated {
                " [truncated]"
            } else {
                ""
            };
            writeln!(report, "{name}: {}{note}", printable(self.failure_message))?;
        }
        if let Some(executable) = self.executable {
            writeln!(report, "Executable build ID: {}", hex(executable))?;
        }
        Ok(())
    }

    fn write_exception_to(&self, report: &mut String) -> std::fmt::Result {
        const WINDOWS_SIGABRT: i32 = 22;
        match self.signal {
            0 => {}
            WINDOWS_SIGABRT => {
                writeln!(report, "Captured signal: SIGABRT")?;
                writeln!(report, "Captured signal number: {WINDOWS_SIGABRT}")?;
            }
            exception => {
                let name = exception_name(exception.cast_unsigned());
                writeln!(report, "Captured exception: {name}")?;
                writeln!(report, "Captured exception code: {:#x}", exception.cast_unsigned())?;
                if matches!(name, "EXCEPTION_ACCESS_VIOLATION" | "EXCEPTION_IN_PAGE_ERROR") {
                    let operation = match self.code {
                        0 => "read",
                        1 => "write",
                        8 => "execute",
                        _ => "unknown",
                    };
                    writeln!(report, "Exception operation: {operation}")?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reports::diagnostics::CrashReportDiagnostics;

    fn frame<'a>(binary: &'a [u8], address: u64, description: &'a [u8]) -> Frame<'a> {
        Frame {
            is_valid: true,
            binary,
            address,
            description,
        }
    }

    fn crash<'a>() -> Crash<'a> {
        Crash {
            browser_name: "Ladybird",
            process: "ladybird-render",
            crashed_at: 1_790_858_096,
            description: "Version: 1.0\n",
            platform_features: "",
            devices: [("Device A", b""), ("Device B", b"GPU\x01"), ("Device C", b"")],
            termination_kind: TerminationKind::Signal,
            termination_value: 11,
            captured: None,
            stack: Vec::new(),
            module_files: Vec::new(),
        }
    }

    #[test]
    fn a_crash_without_a_record_says_how_it_ended() {
        assert_eq!(
            crash().write_report(),
            "Ladybird crash report, format 1\nProcess: ladybird-render\nCrashed at: 2026-10-01T12:34:56Z\n\
             Version: 1.0\nPlatform features: []\nDevice B: GPU?\nTermination signal: SIGSEGV\n\
             Termination signal number: 11\n\nNative stack (binary build ID, object address):\n\
             Unavailable: the process exited without a captured native stack.\n\nStacks may be partial.\n"
        );
    }

    #[test]
    fn a_recorded_crash_reads_back_as_it_was_written() {
        let mut crash = crash();
        crash.termination_kind = TerminationKind::Exception;
        crash.termination_value = 0xc000_0005_u32.cast_signed();
        crash.stack = vec![
            frame(b"\xab\xcd", 0x1234, b"symbol\n + 0x1"),
            frame(b"\x01", 0x10, b""),
            frame(b"", 0, b""),
            Frame::default(),
        ];
        crash.module_files = vec![
            ModuleFile {
                binary: b"\xab\xcd",
                path: b"/home/someone/lib.so",
                symbol_server_keys: None,
            },
            ModuleFile {
                binary: b"\x01",
                path: b"/opt/a\\b",
                symbol_server_keys: None,
            },
            ModuleFile {
                binary: b"\x02",
                path: b"/opt/unused.so",
                symbol_server_keys: None,
            },
        ];
        crash.captured = Some(CapturedCrash {
            failure_kind: 3,
            failure_message: b"oops\x07",
            failure_message_is_truncated: true,
            executable: Some(b"\xab\xcd"),
            ..Default::default()
        });

        let text = crash.write_report();
        let diagnostics = CrashReportDiagnostics::parse(&text);
        assert_eq!(diagnostics.crashed_at(), Some(crash.crashed_at));
        assert_eq!(diagnostics.exception().name, "EXCEPTION_ACCESS_VIOLATION");
        assert_eq!(diagnostics.exception().number, Some(0xc000_0005));
        assert_eq!(diagnostics.header("Rust panic"), "oops? [truncated]");
        assert_eq!(diagnostics.header("Executable build ID"), "abcd");
        assert!(text.contains("\n#0 abcd 0x1234 symbol? + 0x1\n#1 01 0x10\n#2 unavailable\n#3 unavailable\n"));
        assert!(text.contains("\nModules (binary build ID, file name):\nabcd lib.so\n01 unavailable\n\n"));
        assert!(!text.contains("someone") && !text.contains("unused.so"));
        assert!(!text.contains("Symbol server keys"));
    }

    #[test]
    fn windows_modules_give_what_symbol_servers_index_them_by() {
        let mut crash = crash();
        crash.stack = vec![frame(b"\x01", 0x10, b""), frame(b"\x02", 0x20, b"")];
        let module_file = |binary, path, pdb_name| ModuleFile {
            binary,
            path,
            symbol_server_keys: Some(SymbolServerKeys {
                timestamp: 0x0a60_17b3,
                image_size: 0x55_a5000,
                pdb_name,
            }),
        };
        crash.module_files = vec![
            module_file(b"\x01", b"driver.dll", b"driver_release.pdb"),
            module_file(b"\x02", b"C:\\Users\\someone\\codec.dll", b""),
        ];

        let text = crash.write_report();
        assert!(text.contains(
            "\nModules (binary build ID, file name):\n01 driver.dll\n02 unavailable\n\n\
             Symbol server keys (binary build ID, binary timestamp and size, PDB name):\n\
             01 0A6017B355a5000 driver_release.pdb\n02 0A6017B355a5000 unavailable\n\n"
        ));
        assert!(!text.contains("someone"));
        assert!(
            CrashReportDiagnostics::parse(&text)
                .stack
                .contains("0A6017B355a5000 driver_release.pdb")
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn a_fatal_signal_gives_its_registers() {
        let context = |return_address_is_candidate| SignalContext {
            program_counter: frame(b"\x01", 0x10, b""),
            return_address: frame(b"\x02", 0x20, b""),
            return_address_is_candidate,
            fault_address: Some(0),
        };
        let report = |signal, return_address_is_candidate| {
            let mut crash = crash();
            crash.captured = Some(CapturedCrash {
                signal,
                code: 1,
                context: Some(context(return_address_is_candidate)),
                ..Default::default()
            });
            crash.write_report()
        };
        assert!(report(11, false).contains(
            "Captured signal: SIGSEGV\nCaptured signal number: 11\nSignal code: 1\nFault address: 0x0\n\
             Program counter: 01 0x10\nReturn address: 02 0x20\n"
        ));
        let aborted = report(6, true);
        assert!(aborted.contains("Captured signal: SIGABRT\n"));
        assert!(!aborted.contains("Fault address"));
        assert!(aborted.contains("\nReturn address candidate: 02 0x20\n"));
    }
}
