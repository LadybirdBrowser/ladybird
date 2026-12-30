/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A RUSTC_WRAPPER that records the units cargo builds instead of building them: argv, directory and what cargo and
//! its caller set in the environment, beyond $CARGO_REPLAY_BASE_ENV, of each rustc, in $CARGO_REPLAY_LOG. Files that
//! hold only their own path stand in for what rustc would write; cargo builds into a copy of the build directory's
//! layout at $CARGO_REPLAY_ROOT, so that it does not disturb what the build made.
//!
//! Build scripts are not run through the wrapper, so the binary of each is a copy of this one, which records how cargo
//! runs it and prints stand-ins for its output (see driver.rs, which replaces them with what the script prints).
//!
//! cargo runs this once or twice for each unit, thousands of times for a build, so what it takes to start matters.
//! record.py builds it, and reads the log it writes.

use std::collections::HashMap;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

/// Jobserver descriptors only mean something to the process cargo spawned, the recording's own variables to the
/// recording, and the shell's idea of the working directory to nothing: the driver runs a command where it was
/// recorded.
/// The python3 of Xcode, which may run record.py, adds to the MANPATH of the terminal, which no command reads.
const VOLATILE_ENV: &[&str] = &[
    "CARGO_MAKEFLAGS",
    "MAKEFLAGS",
    "MFLAGS",
    "PWD",
    "OLDPWD",
    "MANPATH",
    "CARGO_REPLAY_LOG",
    "CARGO_REPLAY_ROOT",
    "CARGO_REPLAY_BASE_ENV",
    "RUSTC_WRAPPER",
];

fn required_env(name: &str) -> OsString {
    env::var_os(name).unwrap_or_else(|| panic!("{name} is not set"))
}

enum Unit<'a> {
    BuildScript { tag: &'a str },
    Rustc { outputs: &'a [(String, String)] },
}

fn append_field(log: &mut Vec<u8>, value: &[u8]) {
    log.extend_from_slice(value);
    log.push(0);
}

fn append_list(log: &mut Vec<u8>, values: &[Vec<u8>]) {
    append_field(log, values.len().to_string().as_bytes());
    for value in values {
        append_field(log, value);
    }
}

/// Appends a record to the log, which read_log() of record.py reads: the kind and the directory, the tag of a build
/// script or the KIND=PATH of what a rustc writes, then argv, the environment as KEY=VALUE, and the names of what is
/// unset. Each ends in a NUL, which none of them can contain, and how many a list holds goes before it.
fn record(unit: Unit, argv: &[OsString]) {
    let is_volatile = |key: &OsStr| VOLATILE_ENV.iter().any(|name| key == *name);

    // Only what CMake and cargo set; the rest the build inherits, as it does building with cargo.
    let base = fs::read(required_env("CARGO_REPLAY_BASE_ENV")).expect("reading the environment configuring has");
    let base: HashMap<&OsStr, &OsStr> = base
        .split(|byte| *byte == 0)
        .filter_map(|entry| {
            let equals = entry.iter().position(|byte| *byte == b'=')?;
            Some((
                OsStr::from_bytes(&entry[..equals]),
                OsStr::from_bytes(&entry[equals + 1..]),
            ))
        })
        .collect();
    let set: Vec<Vec<u8>> = env::vars_os()
        .filter(|(key, value)| !is_volatile(key) && base.get(key.as_os_str()) != Some(&value.as_os_str()))
        .map(|(key, value)| [key.as_bytes(), b"=", value.as_bytes()].concat())
        .collect();
    let mut unset: Vec<Vec<u8>> = base
        .keys()
        .filter(|key| !is_volatile(key) && env::var_os(key).is_none())
        .map(|key| key.as_bytes().to_vec())
        .collect();
    unset.sort();

    let mut log = Vec::new();
    let kind = if matches!(unit, Unit::Rustc { .. }) {
        "rustc"
    } else {
        "build-script"
    };
    append_field(&mut log, kind.as_bytes());
    append_field(
        &mut log,
        env::current_dir()
            .expect("the working directory")
            .as_os_str()
            .as_bytes(),
    );
    match unit {
        Unit::BuildScript { tag } => append_field(&mut log, tag.as_bytes()),
        Unit::Rustc { outputs } => {
            let outputs: Vec<_> = outputs
                .iter()
                .map(|(kind, path)| format!("{kind}={path}").into_bytes())
                .collect();
            append_list(&mut log, &outputs);
        }
    }
    append_list(
        &mut log,
        &argv
            .iter()
            .map(|argument| argument.as_bytes().to_vec())
            .collect::<Vec<_>>(),
    );
    append_list(&mut log, &set);
    append_list(&mut log, &unset);

    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(required_env("CARGO_REPLAY_LOG"))
        .expect("opening the log");
    file.lock().expect("locking the log");
    file.write_all(&log).expect("writing the log");
}

/// The tag of what a build script prints: a hash (FNV-1a) of where its output goes below the build directory, the same
/// from one recording to the next.
fn tag(out_dir: &Path, root: &Path) -> String {
    let relative = out_dir
        .strip_prefix(root)
        .expect("OUT_DIR to be in the directory recorded into");
    let hash = relative
        .as_os_str()
        .as_bytes()
        .iter()
        .fold(0xcbf29ce484222325_u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
        });
    format!("c2n_{hash:016x}")
}

fn run_as_build_script(argv: &[OsString]) {
    let tag = tag(
        Path::new(&required_env("OUT_DIR")),
        Path::new(&required_env("CARGO_REPLAY_ROOT")),
    );
    record(Unit::BuildScript { tag: &tag }, argv);
    // One of each kind of output, which cargo then puts where it puts that script's output.
    println!("cargo:rustc-link-search={tag}");
    println!("cargo:rustc-link-lib={tag}");
    println!("cargo:rustc-cfg={tag}");
    println!("cargo:rustc-check-cfg=cfg({tag})");
    println!("cargo:rustc-env={}=1", tag.to_uppercase());
    println!("cargo:rustc-link-arg={tag}");
    println!("cargo:c2n={tag}");
}

fn argument<'a>(arguments: &[&'a str], flag: &str) -> Option<&'a str> {
    arguments.iter().enumerate().find_map(|(index, argument)| {
        if *argument == flag {
            return arguments.get(index + 1).copied();
        }
        argument.strip_prefix(flag)?.strip_prefix('=')
    })
}

fn json_string(value: &str) -> String {
    let mut quoted = String::from("\"");
    for c in value.chars() {
        match c {
            '"' | '\\' => quoted.extend(['\\', c]),
            c if c < ' ' => quoted.push_str(&format!("\\u{:04x}", c as u32)),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// The files rustc writes, by kind: dep-info, metadata, and link:<crate type>.
fn outputs(arguments: &[&str]) -> Vec<(String, String)> {
    let crate_name = argument(arguments, "--crate-name").expect("a --crate-name");
    let out_dir = argument(arguments, "--out-dir").expect("an --out-dir");
    let extra = arguments
        .iter()
        .enumerate()
        .find_map(|(index, argument)| {
            let option = if *argument == "-C" {
                arguments.get(index + 1)?
            } else {
                argument.strip_prefix("-C")?
            };
            option.strip_prefix("extra-filename=")
        })
        .unwrap_or("");
    let apple = argument(arguments, "--target").map_or(cfg!(target_vendor = "apple"), |t| t.contains("-apple-"));
    let in_out_dir = |name: String| {
        Path::new(out_dir)
            .join(name)
            .to_str()
            .expect("a path of UTF-8")
            .to_string()
    };

    let mut outputs: Vec<(String, String)> = Vec::new();
    for emit in argument(arguments, "--emit").unwrap_or("link").split(',') {
        let (kind, path) = emit.split_once('=').unwrap_or((emit, ""));
        let default = match kind {
            "dep-info" => format!("{crate_name}{extra}.d"),
            "metadata" => format!("lib{crate_name}{extra}.rmeta"),
            "link" => {
                for pair in arguments.windows(2).filter(|pair| pair[0] == "--crate-type") {
                    let name = match pair[1] {
                        "lib" | "rlib" => format!("lib{crate_name}{extra}.rlib"),
                        "staticlib" => format!("lib{crate_name}{extra}.a"),
                        "bin" => format!("{crate_name}{extra}"),
                        "proc-macro" | "dylib" | "cdylib" if apple => format!("lib{crate_name}{extra}.dylib"),
                        "proc-macro" | "dylib" | "cdylib" => format!("lib{crate_name}{extra}.so"),
                        other => panic!("unknown crate type {other}"),
                    };
                    outputs.push((format!("link:{}", pair[1]), in_out_dir(name)));
                }
                if arguments.contains(&"--test") {
                    outputs.push(("link:test".to_string(), in_out_dir(format!("{crate_name}{extra}"))));
                }
                continue;
            }
            _ => continue,
        };
        outputs.push((
            kind.to_string(),
            if path.is_empty() {
                in_out_dir(default)
            } else {
                path.to_string()
            },
        ));
    }
    outputs
}

fn write_stand_ins(arguments: &[&str], outputs: &[(String, String)]) {
    let is_build_script = argument(arguments, "--crate-name") == Some("build_script_build");
    for (kind, path) in outputs {
        fs::create_dir_all(Path::new(path).parent().expect("a directory")).expect("making the output directory");
        let content = if kind == "link:bin" && is_build_script {
            // Written anew, since cargo compares the time of what a unit made with that of what the unit reads.
            fs::read(env::current_exe().expect("the path of the recorder")).expect("reading the recorder")
        } else if kind == "dep-info" {
            // cargo reads this for its own bookkeeping.
            let made: Vec<&str> = outputs
                .iter()
                .filter(|(k, _)| k != "dep-info")
                .map(|(_, p)| p.as_str())
                .collect();
            format!("{}:\n", made.join(" ")).into_bytes()
        } else {
            // Which tells a copy cargo makes of it from one of another output (see record.py).
            path.clone().into_bytes()
        };
        fs::write(path, content).expect("writing a stand-in");
        if kind == "link:bin" || kind == "link:test" {
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("making a stand-in executable");
        }
    }
    if argument(arguments, "--json").is_some_and(|json| json.contains("artifacts")) {
        for (kind, path) in outputs {
            let emit = if kind.starts_with("link") { "link" } else { kind };
            eprintln!(
                r#"{{"$message_type":"artifact","artifact":{},"emit":"{emit}"}}"#,
                json_string(path)
            );
        }
    }
}

fn main() {
    let argv: Vec<OsString> = env::args_os().collect();
    // cargo gives the wrapper the rustc to run, and build scripts nothing.
    if argv.len() == 1 {
        return run_as_build_script(&argv);
    }
    let rustc_command = &argv[1..];
    let arguments: Option<Vec<&str>> = rustc_command[1..].iter().map(|argument| argument.to_str()).collect();
    let arguments = arguments.expect("arguments of UTF-8");
    if argument(&arguments, "--crate-name").is_none() || arguments.iter().any(|a| a.starts_with("--print")) {
        // cargo's probes of the compiler.
        let error = Command::new(&rustc_command[0]).args(&rustc_command[1..]).exec();
        panic!("running {}: {error}", rustc_command[0].display());
    }
    let outputs = outputs(&arguments);
    write_stand_ins(&arguments, &outputs);
    record(Unit::Rustc { outputs: &outputs }, rustc_command);
}
