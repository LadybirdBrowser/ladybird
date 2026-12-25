/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Runs the commands of a recording of cargo's builds (see recorder.py), with the stand-ins that build scripts printed
//! while cargo was recorded replaced by what they print when they run.
//!
//!   driver rustc <depfile> <dependencies file> <tag>=<build script output>... -- <rustc> <args>...
//!   driver build-script <output> <tag>=<build script output>... -- <build script>
//!
//! While recording, each build script prints one of each kind of output, tagged c2n_<hash>, so cargo puts the tags
//! where it puts that script's output: which units get its -l, in what order -L paths come, which build scripts get
//! its metadata as DEP_ variables. Swapping each tag for the real output leaves cargo's rules to cargo.
//!
//! Both run in the environment of the recording, which the command line they're run from sets, and show what the
//! command printed only when it fails, as a build with cargo does. With $CARGO_REPLAY_DISTRIBUTOR set, the rustc of a
//! lib is handed to it instead (see distribution_command()), along with the dependencies file, which lists what rustc
//! reads of the dependencies. Any other rustc runs here, through the build's RUSTC_WRAPPER (see rustc_wrapper()).

use std::collections::{BTreeMap, HashMap};
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, exit};
use std::time::SystemTime;

type Environment = Vec<(String, String)>;

/// What a build script prints, as the Cargo book's "Outputs of the Build Script" has it:
/// https://doc.rust-lang.org/cargo/reference/build-scripts.html#outputs-of-the-build-script
#[derive(Default)]
struct BuildOutput {
    cfgs: Vec<String>,
    check_cfgs: Vec<String>,
    env: Vec<(String, String)>,
    library_paths: Vec<String>,
    library_links: Vec<String>,
    // (kind, arg): "all" for rustc-link-arg, else what follows rustc-link-arg-.
    linker_args: Vec<(String, String)>,
    metadata: Vec<(String, String)>,
    errors: Vec<String>,
}

impl BuildOutput {
    fn parse(text: &str) -> Result<BuildOutput, String> {
        let mut out = BuildOutput::default();
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("cargo::") {
                let (key, value) = rest.split_once('=').unwrap_or((rest, ""));
                if key == "metadata" {
                    let (k, v) = value.split_once('=').unwrap_or((value, ""));
                    out.metadata.push((k.to_string(), v.to_string()));
                } else {
                    out.directive(key, value, line)?;
                }
            } else if let Some(rest) = line.strip_prefix("cargo:") {
                let (key, value) = rest.split_once('=').unwrap_or((rest, ""));
                // The old syntax takes any key it doesn't know as metadata.
                if !out.directive(key, value, line)? {
                    out.metadata.push((key.to_string(), value.to_string()));
                }
            }
        }
        Ok(out)
    }

    fn directive(&mut self, key: &str, value: &str, line: &str) -> Result<bool, String> {
        match key {
            "rustc-cfg" => self.cfgs.push(value.to_string()),
            "rustc-check-cfg" => self.check_cfgs.push(value.to_string()),
            "rustc-env" => {
                let (k, v) = value.split_once('=').unwrap_or((value, ""));
                self.env.push((k.to_string(), v.to_string()));
            }
            "rustc-link-search" => self.library_paths.push(value.to_string()),
            "rustc-link-lib" => self.library_links.push(value.to_string()),
            "rustc-flags" => {
                let mut tokens = value.split_whitespace();
                while let Some(token) = tokens.next() {
                    let (flag, rest) = token.split_at(token.len().min(2));
                    let rest = if rest.is_empty() {
                        tokens.next().unwrap_or("")
                    } else {
                        rest
                    };
                    match flag {
                        "-l" => self.library_links.push(rest.to_string()),
                        "-L" => self.library_paths.push(rest.to_string()),
                        _ => return Err(format!("rustc-flags only takes -l and -L: {line}")),
                    }
                }
            }
            "rustc-link-arg" => self.linker_args.push(("all".to_string(), value.to_string())),
            "rustc-cdylib-link-arg" => self.linker_args.push(("cdylib".to_string(), value.to_string())),
            // Shown only when the build script fails, along with the rest of what it printed.
            "warning" => {}
            "error" => self.errors.push(value.to_string()),
            _ if key.starts_with("rustc-link-arg-") => self
                .linker_args
                .push((key["rustc-link-arg-".len()..].to_string(), value.to_string())),
            _ if key.starts_with("rerun-if-") => {}
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn read(path: &str) -> Result<BuildOutput, String> {
        let text = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        let out = BuildOutput::parse(&text)?;
        if let Some((kind, _)) = out.linker_args.iter().find(|(kind, _)| kind != "all") {
            // cargo refuses a stand-in for these from a package without such a target, so none was recorded.
            return Err(format!(
                "{path}: rustc-link-arg-{kind} isn't supported; build with cargo instead"
            ));
        }
        Ok(out)
    }
}

/// The c2n_<16 hex digits> tag that s is, if it is one.
fn as_tag(s: &str) -> Option<&str> {
    let hex = s.strip_prefix("c2n_")?;
    (hex.len() == 16 && hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))).then_some(s)
}

/// The tag in an argument cargo made of one: the tag itself, link-arg=<tag> or cfg(<tag>).
fn tag_in_arg(s: &str) -> Option<&str> {
    as_tag(s)
        .or_else(|| s.strip_prefix("link-arg=").and_then(as_tag))
        .or_else(|| {
            s.strip_prefix("cfg(")
                .and_then(|s| s.strip_suffix(')'))
                .and_then(as_tag)
        })
}

fn read_outputs(tags: &[String]) -> Result<HashMap<String, BuildOutput>, String> {
    let mut outputs = HashMap::new();
    for t in tags {
        let (name, path) = t.split_once('=').ok_or_else(|| format!("bad tag argument {t}"))?;
        outputs.insert(name.to_string(), BuildOutput::read(path)?);
    }
    Ok(outputs)
}

fn output_of<'a>(outputs: &'a HashMap<String, BuildOutput>, tag: &str) -> Result<&'a BuildOutput, String> {
    outputs
        .get(tag)
        .ok_or_else(|| format!("no build script output given for {tag}"))
}

/// The directory the build directory's target directory is, for a unit's --out-dir.
fn target_root(argv: &[String]) -> PathBuf {
    let value = |flag: &str| argv.iter().position(|a| a == flag).and_then(|i| argv.get(i + 1));
    let out_dir = Path::new(value("--out-dir").map(String::as_str).unwrap_or(""));
    let root = out_dir.parent().and_then(Path::parent).unwrap_or(out_dir);
    match value("--target") {
        Some(target) if root.file_name().is_some_and(|name| name == target.as_str()) => {
            root.parent().unwrap_or(root).to_path_buf()
        }
        _ => root.to_path_buf(),
    }
}

/// A unit's rustc and environment with the tags replaced.
fn substitute_rustc(
    argv: &[String],
    environment: Environment,
    outputs: &HashMap<String, BuildOutput>,
) -> Result<(Vec<String>, Environment), String> {
    // cargo passes every -L at once, those in the target directory first, so that a copy elsewhere of a library a
    // build script built doesn't win; within each kind the order holds.
    let root = target_root(argv);
    let mut new = Vec::new();
    let mut paths: Vec<String> = Vec::new();
    let mut paths_at = None;
    let mut i = 0;
    while i < argv.len() {
        let a = argv[i].as_str();
        let tag = argv.get(i + 1).and_then(|next| tag_in_arg(next));
        let (true, Some(tag)) = (matches!(a, "-L" | "-l" | "--cfg" | "--check-cfg" | "-C"), tag) else {
            new.push(argv[i].clone());
            i += 1;
            continue;
        };
        let out = output_of(outputs, tag)?;
        match a {
            "-L" => {
                paths_at.get_or_insert(new.len());
                paths.extend(out.library_paths.iter().cloned());
            }
            "-l" => out
                .library_links
                .iter()
                .for_each(|lib| new.extend(["-l".to_string(), lib.clone()])),
            "--cfg" => out
                .cfgs
                .iter()
                .for_each(|c| new.extend(["--cfg".to_string(), c.clone()])),
            "--check-cfg" => out
                .check_cfgs
                .iter()
                .for_each(|c| new.extend(["--check-cfg".to_string(), c.clone()])),
            _ => out
                .linker_args
                .iter()
                .for_each(|(_, v)| new.extend(["-C".to_string(), format!("link-arg={v}")])),
        }
        i += 2;
    }
    if let Some(at) = paths_at {
        let in_target =
            |p: &String| Path::new(p.split_once('=').map_or(p.as_str(), |(_, path)| path)).starts_with(&root);
        paths.sort_by_key(|p| !in_target(p));
        let flags: Vec<String> = paths.into_iter().flat_map(|p| ["-L".to_string(), p]).collect();
        new.splice(at..at, flags);
    }
    let mut new_env = Vec::new();
    for (k, v) in environment {
        match as_tag(&k.to_lowercase()) {
            Some(tag) => new_env.extend(output_of(outputs, tag)?.env.iter().cloned()),
            None => new_env.push((k, v)),
        }
    }
    Ok((new, new_env))
}

/// A build script's environment, with the metadata its dependencies' build scripts printed as DEP_ variables.
fn substitute_build_script_env(
    environment: Environment,
    outputs: &HashMap<String, BuildOutput>,
) -> Result<Environment, String> {
    let mut new_env = Vec::new();
    for (k, v) in environment {
        let Some(links) = k.strip_prefix("DEP_").and_then(|k| k.strip_suffix("_C2N")) else {
            new_env.push((k, v));
            continue;
        };
        for (key, value) in &output_of(outputs, &v)?.metadata {
            let key: String = key
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() {
                        c.to_ascii_uppercase()
                    } else {
                        '_'
                    }
                })
                .collect();
            new_env.push((format!("DEP_{links}_{key}"), value.clone()));
        }
    }
    Ok(new_env)
}

/// The make-style depfile rustc wrote, with its paths absolute, since rustc writes them relative to the directory it
/// ran in and ninja reads them relative to its own, and without the comments that list the environment rustc read,
/// which CMake can't parse; the command holds the environment anyway.
fn make_depfile_absolute(depfile: &str, base: &Path) -> io::Result<()> {
    // NB: The paths in the depfile are escaped as make has them, and the directory put before them has to be as well.
    let base = base
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace(' ', "\\ ")
        .replace('#', "\\#")
        .replace('$', "$$");
    let absolute = |p: &str| {
        if p.is_empty() || p.starts_with('/') {
            p.to_string()
        } else {
            format!("{base}/{p}")
        }
    };
    let mut out = String::new();
    for line in fs::read_to_string(depfile)?.lines() {
        if line.starts_with('#') {
            continue;
        }
        if line.trim().is_empty() {
            out.push('\n');
            continue;
        }
        let (target, deps) = match line.split_once(": ") {
            Some((target, deps)) => (target, deps),
            None => (line.trim_end_matches(':'), ""),
        };
        // Paths are separated by spaces that no backslash escapes.
        let mut paths = Vec::new();
        let mut current = String::new();
        let mut chars = deps.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\\' && chars.peek() == Some(&' ') {
                current.push_str("\\ ");
                chars.next();
            } else if c == ' ' {
                if !current.is_empty() {
                    paths.push(absolute(&std::mem::take(&mut current)));
                }
            } else {
                current.push(c);
            }
        }
        if !current.is_empty() {
            paths.push(absolute(&current));
        }
        out.push_str(&format!("{}: {}\n", absolute(target), paths.join(" ")));
    }
    let tmp = format!("{depfile}.tmp");
    fs::write(&tmp, out)?;
    fs::rename(tmp, depfile)
}

/// A command line of the driver: arguments before the tags, the tags, and after -- the command to run.
struct Arguments<'a> {
    fixed: &'a [String],
    tags: &'a [String],
    command: &'a [String],
}

fn split_arguments(args: &[String], fixed: usize) -> Result<Arguments<'_>, String> {
    let sep = args.iter().position(|a| a == "--").ok_or("missing --")?;
    if sep < fixed || sep + 1 >= args.len() {
        return Err("too few arguments".to_string());
    }
    Ok(Arguments {
        fixed: &args[..fixed],
        tags: &args[fixed..sep],
        command: &args[sep + 1..],
    })
}

fn json_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Whether a distributor can build the unit elsewhere: rustc links nothing for a lib, so it needs no linker there.
fn distributable(argv: &[String]) -> bool {
    let types: Vec<&String> = argv
        .windows(2)
        .filter(|w| w[0] == "--crate-type")
        .map(|w| &w[1])
        .collect();
    !types.is_empty() && types.iter().all(|t| matches!(t.as_str(), "lib" | "rlib" | "staticlib"))
}

/// The command that hands the job to $CARGO_REPLAY_DISTRIBUTOR as a JSON file of its command line, environment,
/// directory, depfile and the dependencies it reads, and the file; the distributor runs it somewhere and leaves the
/// outputs where rustc would. The environment may hold secrets, so only the user reads the file, which is removed once
/// the distributor is done with it.
fn distribution_command(
    distributor: &str,
    argv: &[String],
    environment: &Environment,
    depfile: &str,
    dependencies: &str,
) -> Result<(Command, String), String> {
    let cwd = env::current_dir().map_err(|e| e.to_string())?;
    let list = |items: Vec<String>| items.join(",");
    let job = format!(
        "{{\"argv\":[{}],\"env\":{{{}}},\"cwd\":{},\"depfile\":{},\"dependencies\":{}}}",
        list(argv.iter().map(|a| json_string(a)).collect()),
        list(
            environment
                .iter()
                .map(|(k, v)| format!("{}:{}", json_string(k), json_string(v)))
                .collect()
        ),
        json_string(&cwd.to_string_lossy()),
        json_string(depfile),
        json_string(dependencies),
    );
    let job_file = format!("{depfile}.job.json");
    let mut file = fs::OpenOptions::new();
    file.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut file, 0o600);
    std::io::Write::write_all(
        &mut file.open(&job_file).map_err(|e| format!("{job_file}: {e}"))?,
        job.as_bytes(),
    )
    .map_err(|e| format!("{job_file}: {e}"))?;
    let mut command = Command::new(distributor);
    command.arg(&job_file);
    Ok((command, job_file))
}

/// The JSON string that starts at the beginning of s, decoded.
fn decode_json_string(s: &str) -> Option<String> {
    let mut chars = s.strip_prefix('"')?.chars();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                'b' => out.push('\u{8}'),
                'f' => out.push('\u{c}'),
                'u' => {
                    let mut unit = || u32::from_str_radix(&chars.by_ref().take(4).collect::<String>(), 16).ok();
                    let high = unit()?;
                    let code = if (0xd800..0xdc00).contains(&high) {
                        let rest = chars.as_str();
                        let low = u32::from_str_radix(rest.strip_prefix("\\u")?.get(..4)?, 16).ok()?;
                        chars.nth(5);
                        0x10000 + ((high - 0xd800) << 10) + (low - 0xdc00)
                    } else {
                        high
                    };
                    out.push(char::from_u32(code)?);
                }
                other => out.push(other),
            },
            c => out.push(c),
        }
    }
    None
}

/// What cargo shows of the JSON messages rustc writes with --error-format=json: the rendered text of each diagnostic,
/// and nothing of the notices of the files it wrote. Anything else rustc prints passes through.
fn rendered_rustc_messages(stderr: &str) -> String {
    let mut out = String::new();
    for line in stderr.lines() {
        let message_type = line.strip_prefix("{\"$message_type\":").and_then(decode_json_string);
        match message_type.as_deref() {
            Some("diagnostic") => {
                // Its own rendering is its last field; those of the children before it are null.
                let rendered = line
                    .rfind("\"rendered\":")
                    .and_then(|at| decode_json_string(&line[at + "\"rendered\":".len()..]));
                out.push_str(&rendered.unwrap_or_default());
            }
            Some(_) => {}
            None => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    out
}

/// Prints what a command printed, which a build shows only when the command fails, as building with cargo does.
fn print_output(stdout: &[u8], stderr: &str) {
    let mut out = io::stderr().lock();
    out.write_all(stdout).ok();
    out.write_all(stderr.as_bytes()).ok();
}

/// The program the build runs rustc through, as cargo does through RUSTC_WRAPPER, such as sccache: what generate.py
/// wrote beside the driver, where a change of it alone doesn't build anything again, as it doesn't with cargo.
fn rustc_wrapper() -> Option<String> {
    let file = env::current_exe().ok()?.with_file_name("rustc-wrapper");
    let wrapper = fs::read_to_string(file).ok()?.trim().to_string();
    (!wrapper.is_empty()).then_some(wrapper)
}

fn run_rustc(args: &[String]) -> Result<i32, String> {
    let arguments = split_arguments(args, 2)?;
    let depfile = &arguments.fixed[0];
    let dependencies = &arguments.fixed[1];
    let outputs = read_outputs(arguments.tags)?;
    let (argv, environment) = substitute_rustc(arguments.command, env::vars().collect(), &outputs)?;
    // What another machine compiles doesn't take a slot here.
    let (mut command, slot, job_file) = match env::var("CARGO_REPLAY_DISTRIBUTOR") {
        Ok(distributor) if !distributor.is_empty() && distributable(&argv) && !depfile.is_empty() => {
            let (command, job_file) = distribution_command(&distributor, &argv, &environment, depfile, dependencies)?;
            (command, None, Some(job_file))
        }
        _ => {
            let mut command = match rustc_wrapper() {
                Some(wrapper) => {
                    let mut command = Command::new(wrapper);
                    command.args(&argv);
                    command
                }
                None => {
                    let mut command = Command::new(&argv[0]);
                    command.args(&argv[1..]);
                    command
                }
            };
            command.env_clear().envs(environment);
            (command, Some(local_slot()?), None)
        }
    };
    let program = command.get_program().to_string_lossy().into_owned();
    let result = command.output();
    drop(slot);
    if let Some(job_file) = job_file {
        fs::remove_file(&job_file).ok();
    }
    let result = result.map_err(|e| format!("{program}: {e}"))?;
    let code = result.status.code().unwrap_or(1);
    if code != 0 {
        print_output(
            &result.stdout,
            &rendered_rustc_messages(&String::from_utf8_lossy(&result.stderr)),
        );
    }
    if code == 0 && !depfile.is_empty() {
        let cwd = env::current_dir().map_err(|e| e.to_string())?;
        make_depfile_absolute(depfile, &cwd).map_err(|e| format!("{depfile}: {e}"))?;
    }
    Ok(code)
}

/// FNV-1a, to notice when a file's content changes.
fn digest(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    })
}

/// path -> (content digest, modification time) of the files below dir. A symbolic link, such as one that a build
/// script puts there to a library its tests load, is known by where it leads, and has no time of its own to keep: the
/// time of what it leads to isn't the script's to set.
fn snapshot(dir: &Path, files: &mut BTreeMap<PathBuf, (u64, Option<SystemTime>)>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = entry.metadata() else { continue };
        if metadata.is_symlink() {
            if let Ok(target) = fs::read_link(&path) {
                files.insert(path, (digest(target.as_os_str().as_encoded_bytes()), None));
            }
        } else if metadata.is_dir() {
            snapshot(&path, files);
        } else if let (Ok(bytes), Ok(mtime)) = (fs::read(&path), metadata.modified()) {
            files.insert(path, (digest(&bytes), Some(mtime)));
        }
    }
}

/// The files a build script's output says to rerun it for.
fn build_script_inputs(stdout: &str, manifest_dir: &Path) -> Vec<PathBuf> {
    // NB: With the directories, whose times change as files are added to or removed from them, which the scripts that
    //     look at a directory for that care about.
    fn walk(dir: &Path, skip: &[&str], out: &mut Vec<PathBuf>) {
        out.push(dir.to_path_buf());
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if !skip.iter().any(|s| path.file_name().is_some_and(|n| n == *s)) {
                    walk(&path, skip, out);
                }
            } else {
                out.push(path);
            }
        }
    }
    let mut deps = Vec::new();
    let mut rerun_seen = false;
    for line in stdout.lines() {
        if let Some(path) = line
            .strip_prefix("cargo::rerun-if-changed=")
            .or_else(|| line.strip_prefix("cargo:rerun-if-changed="))
        {
            rerun_seen = true;
            let path = manifest_dir.join(path);
            if path.is_dir() {
                walk(&path, &[], &mut deps);
            } else {
                deps.push(path);
            }
        }
        if line.starts_with("cargo::rerun-if-env-changed=") || line.starts_with("cargo:rerun-if-env-changed=") {
            rerun_seen = true;
        }
    }
    if !rerun_seen {
        // Without rerun-if lines, cargo reruns the script when anything in its package changes.
        walk(manifest_dir, &["target", ".git"], &mut deps);
    }
    deps.retain(|d| d.exists());
    deps
}

fn escape_depfile_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "\\\\")
        .replace(' ', "\\ ")
        .replace('#', "\\#")
        .replace('$', "$$")
}

fn write_if_changed(path: &Path, content: &str) -> io::Result<()> {
    if fs::read_to_string(path).is_ok_and(|old| old == content) {
        return Ok(());
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, content)?;
    fs::rename(tmp, path)
}

fn run_build_script(args: &[String]) -> Result<i32, String> {
    let arguments = split_arguments(args, 1)?;
    let command = arguments.command;
    let output = Path::new(&arguments.fixed[0]);
    let outputs = read_outputs(arguments.tags)?;
    let environment = substitute_build_script_env(env::vars().collect(), &outputs)?;
    let out_dir = PathBuf::from(env::var("OUT_DIR").map_err(|_| "OUT_DIR isn't set")?);
    let mut before = BTreeMap::new();
    snapshot(&out_dir, &mut before);

    let slot = local_slot()?;
    let result = Command::new(&command[0])
        .args(&command[1..])
        .env_clear()
        .envs(environment)
        .output()
        .map_err(|e| format!("{}: {e}", command[0]))?;
    drop(slot);
    let stdout = String::from_utf8_lossy(&result.stdout).into_owned();
    let printed = BuildOutput::parse(&stdout)?;
    if !result.status.success() || !printed.errors.is_empty() {
        print_output(&result.stdout, &String::from_utf8_lossy(&result.stderr));
        for error in &printed.errors {
            eprintln!("error: {error}");
        }
        return Ok(result.status.code().filter(|c| *c != 0).unwrap_or(1));
    }
    let cwd = env::current_dir().map_err(|e| e.to_string())?;

    // What the script wrote again as it was keeps its time, so that what includes it isn't rebuilt.
    let mut after = BTreeMap::new();
    snapshot(&out_dir, &mut after);
    for (path, (hash, _)) in &after {
        if let Some((old_hash, Some(old_mtime))) = before.get(path)
            && old_hash == hash
            && let Ok(file) = fs::File::options().write(true).open(path)
        {
            file.set_modified(*old_mtime).ok();
        }
    }
    // The output changes when what the script printed or wrote does, and only then, so that what depends on it is
    // rebuilt in the same build when it has to be, and not otherwise.
    let written = after.iter().fold(0xcbf29ce484222325u64, |h, (path, (hash, _))| {
        digest(format!("{h:x}\0{}\0{hash:x}", path.display()).as_bytes())
    });
    let content = format!("{stdout}# OUT_DIR {written:016x}\n");
    write_if_changed(output, &content).map_err(|e| format!("{}: {e}", output.display()))?;
    BuildOutput::read(&output.to_string_lossy())?;

    let deps: Vec<String> = build_script_inputs(&stdout, &cwd)
        .iter()
        .map(|d| escape_depfile_path(d))
        .collect();
    let depfile = format!("{}: {}\n", escape_depfile_path(output), deps.join(" "));
    fs::write(format!("{}.d", output.display()), depfile).map_err(|e| e.to_string())?;
    Ok(0)
}

/// One of as many slots as the machine has cores, held while a command runs: ninja runs as many commands at once as
/// its -j says, which a build with distributed C++ makes far more than the machine has cores. The slots are files next
/// to the driver, each locked by whoever holds it.
fn local_slot() -> Result<fs::File, String> {
    let directory = env::current_exe().map_err(|e| e.to_string())?.with_file_name("slots");
    fs::create_dir_all(&directory).map_err(|e| format!("{}: {e}", directory.display()))?;
    let count = std::thread::available_parallelism().map_or(1, |n| n.get());
    let start = std::process::id() as usize;
    loop {
        for i in 0..count {
            let path = directory.join(((start + i) % count).to_string());
            let file = fs::File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&path)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            if file.try_lock().is_ok() {
                return Ok(file);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let result = match args.get(1).map(String::as_str) {
        Some("rustc") => run_rustc(&args[2..]),
        Some("build-script") => run_build_script(&args[2..]),
        _ => Err("usage: driver rustc|build-script ...".to_string()),
    };
    match result {
        Ok(code) => exit(code),
        Err(message) => {
            eprintln!("cargo replay driver: {message}");
            exit(1);
        }
    }
}
