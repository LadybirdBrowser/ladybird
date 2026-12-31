/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lets everything else that the user runs go before a process of ours on Linux, or ends that.
//!
//! An ordinary process may lower the nice level of another one but not raise it again, so this moves the process to
//! another control group instead, with all of its threads. The systemd of the user makes a scope for it in the slice for
//! background tasks, which gets a smaller share of a busy CPU. Without a systemd that manages the group of the process,
//! nothing changes.

use std::error::Error;
use std::fmt::Display;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};
use std::{fs, thread};

use dbus::arg::{RefArg, Variant};
use dbus::blocking::Connection;
use rustix::fs::{Access, access};

use crate::rust_panic::abort_on_panic;

type Properties<'a> = Vec<(&'a str, Variant<Box<dyn RefArg>>)>;

/// Moves processes as asked, by their ID and whether they are to run in the background.
fn run(requests: &Receiver<(i32, bool)>) -> Result<(), Box<dyn Error>> {
    // NB: All of our processes start in the control group of the browser.
    let browser_group = control_group("self")?;
    if !may_return_to(&browser_group) {
        return Err("systemd does not manage the control group of the browser for the user".into());
    }
    let bus = Connection::new_session()?;
    let mut has_failed = false;
    for (scope_number, (process_id, in_background)) in requests.iter().enumerate() {
        if in_background {
            if !has_failed && let Err(error) = move_to_background(&bus, process_id, scope_number, &browser_group) {
                log(&*error);
                has_failed = true;
            }
        } else if let Err(error) = fs::write(browser_group.join("cgroup.procs"), process_id.to_string())
            && control_group(process_id).is_ok()
        {
            log(&error);
        }
    }
    Ok(())
}

fn move_to_background(
    bus: &Connection,
    process_id: i32,
    scope_number: usize,
    browser_group: &Path,
) -> Result<(), Box<dyn Error>> {
    let is_in_browser_group = || control_group(process_id).is_ok_and(|group| group == browser_group);
    // NB: The process may be gone by now, and its ID may belong to one that is not ours.
    if !is_in_browser_group() {
        return Ok(());
    }

    // https://www.freedesktop.org/software/systemd/man/latest/org.freedesktop.systemd1.html
    let systemd = bus.with_proxy(
        "org.freedesktop.systemd1",
        "/org/freedesktop/systemd1",
        Duration::from_secs(25),
    );
    // NB: systemd removes the scope once the process has left it.
    let name = format!("app-ladybird-background-{process_id}-{scope_number}.scope");
    let properties: Properties = vec![
        ("Slice", Variant(Box::new("background.slice".to_owned()))),
        ("CollectMode", Variant(Box::new("inactive-or-failed".to_owned()))),
        ("PIDs", Variant(Box::new(vec![process_id.cast_unsigned()]))),
    ];
    let result: Result<(), _> = systemd.method_call(
        "org.freedesktop.systemd1.Manager",
        "StartTransientUnit",
        (name, "fail", properties, Vec::<(&str, Properties)>::new()),
    );

    // NB: systemd answers before it moves the process, which would undo a move back that is made too early.
    let deadline = Instant::now() + Duration::from_secs(5);
    while is_in_browser_group() {
        if result.is_err() {
            return Ok(result?);
        }
        if Instant::now() >= deadline {
            return Err("systemd did not move the process".into());
        }
        thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}

fn log(error: &dyn Error) {
    // NB: eprintln!() panics if it cannot write.
    let _ = writeln!(io::stderr(), "Cannot run hidden tabs in the background: {error}");
}

/// The directory of the control group that the process is in.
fn control_group(process_id: impl Display) -> io::Result<PathBuf> {
    let groups = fs::read_to_string(format!("/proc/{process_id}/cgroup"))?;
    // NB: Only the unified hierarchy, which has this number, lets a user manage groups.
    let path = groups
        .lines()
        .find_map(|line| line.strip_prefix("0::/"))
        .ok_or_else(|| io::Error::from(io::ErrorKind::Unsupported))?;
    Ok(Path::new("/sys/fs/cgroup").join(path))
}

/// Whether the system lets us move a process from the slice for background tasks to the group. A process that was
/// started from a remote login, for one, is in a group that the systemd of the user does not manage.
fn may_return_to(group: &Path) -> bool {
    let user_manager = format!("user@{}.service", rustix::process::geteuid().as_raw());
    let common_ancestor = group.ancestors().find(|ancestor| ancestor.ends_with(&user_manager));
    common_ancestor.is_some_and(|common_ancestor| {
        [common_ancestor, group]
            .iter()
            .all(|group| access(group.join("cgroup.procs"), Access::WRITE_OK).is_ok())
    })
}

/// Moves the process to the background soon, or out of it again.
#[unsafe(no_mangle)]
pub extern "C" fn background_processes_move(process_id: i32, in_background: bool) {
    static REQUESTS: OnceLock<Sender<(i32, bool)>> = OnceLock::new();
    abort_on_panic(|| {
        let requests = REQUESTS.get_or_init(|| {
            let (sender, receiver) = channel();
            let _ = thread::Builder::new()
                .name("BackgroundProcs".to_owned())
                .spawn(move || {
                    abort_on_panic(|| {
                        if let Err(error) = run(&receiver) {
                            log(&*error);
                        }
                    });
                });
            sender
        });
        let _ = requests.send((process_id, in_background));
    });
}
