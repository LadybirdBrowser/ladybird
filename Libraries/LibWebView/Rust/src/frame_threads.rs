/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lets the threads of our processes that a frame waits for run before the threads of other programs on Linux.
//!
//! An ordinary process may lower its threads but not raise them, so RealtimeKit is asked to do the latter. Without one,
//! or if it refuses, nothing changes. It takes 25 requests in 20 seconds from all programs of a user, so only the few
//! threads that every frame goes through are raised, and only while a tab is shown.

use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::path::Path;
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use dbus::blocking::Connection;
use dbus::channel::Channel;
use rustix::process::{Pid, setpriority_process};

use crate::rust_panic::abort_on_panic;

const RAISED_NICE_LEVEL: i32 = -8;
const REQUEST_WINDOW: Duration = Duration::from_secs(20);
const MAX_REQUESTS_IN_WINDOW: usize = 15;

enum Request {
    /// Raise the main thread of the process, and its threads with these names.
    Raise(i32, &'static [&'static str]),
    Lower(i32),
}

static REQUESTS: OnceLock<Sender<Request>> = OnceLock::new();

struct Process {
    thread_names: &'static [&'static str],
    raised: HashSet<i32>,
}

impl Process {
    fn lower(self) {
        self.raised.into_iter().for_each(lower);
    }
}

fn lower(thread_id: i32) {
    // NB: The thread may be gone by now.
    let _ = setpriority_process(Pid::from_raw(thread_id), 0);
}

fn connect_to_system_bus() -> Result<Connection, dbus::Error> {
    // NB: A libdbus that is not the one of the system does not know where the system keeps the socket of its bus.
    let address = env::var("DBUS_SYSTEM_BUS_ADDRESS").unwrap_or_else(|_| {
        "unix:path=/run/dbus/system_bus_socket;unix:path=/var/run/dbus/system_bus_socket".to_owned()
    });
    let mut channel = Channel::open_private(&address)?;
    channel.register()?;
    Ok(channel.into())
}

/// Raises and lowers threads, unless RealtimeKit refuses the first one.
fn run(requests: &Receiver<Request>, processes: &mut HashMap<i32, Process>) -> Result<(), dbus::Error> {
    let bus = connect_to_system_bus()?;
    let realtime_kit = bus.with_proxy(
        "org.freedesktop.RealtimeKit1",
        "/org/freedesktop/RealtimeKit1",
        Duration::from_secs(25),
    );
    let mut latest_requests: Vec<Instant> = Vec::new();
    let mut has_raised_any = false;
    loop {
        // NB: A process starts some of its threads late, and others have to wait until RealtimeKit takes more requests.
        let is_complete = processes
            .values()
            .all(|process| process.raised.len() > process.thread_names.len());
        let request = if is_complete {
            requests.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            requests.recv_timeout(Duration::from_secs(1))
        };
        if matches!(request, Err(RecvTimeoutError::Disconnected)) {
            return Ok(());
        }
        for request in request.into_iter().chain(requests.try_iter()) {
            match request {
                Request::Raise(process_id, thread_names) => {
                    processes.entry(process_id).or_insert_with(|| Process {
                        thread_names,
                        raised: HashSet::new(),
                    });
                }
                Request::Lower(process_id) => {
                    if let Some(process) = processes.remove(&process_id) {
                        process.lower();
                    }
                }
            }
        }

        processes.retain(|process_id, _| Path::new(&format!("/proc/{process_id}")).exists());
        for (&process_id, process) in &mut *processes {
            for thread_id in find_threads(process_id, process.thread_names).unwrap_or_default() {
                latest_requests.retain(|request| request.elapsed() < REQUEST_WINDOW);
                if process.raised.contains(&thread_id) || latest_requests.len() >= MAX_REQUESTS_IN_WINDOW {
                    continue;
                }
                latest_requests.push(Instant::now());
                // NB: Without an answer, the thread may still have been raised, and has to be lowered later.
                process.raised.insert(thread_id);
                let arguments = (
                    u64::from(process_id.cast_unsigned()),
                    u64::from(thread_id.cast_unsigned()),
                    RAISED_NICE_LEVEL,
                );
                let result: Result<(), _> = realtime_kit.method_call(
                    "org.freedesktop.RealtimeKit1",
                    "MakeThreadHighPriorityWithPID",
                    arguments,
                );
                let Err(error) = result else {
                    has_raised_any = true;
                    continue;
                };
                // NB: A thread that is gone by now says nothing about the next one.
                if Path::new(&format!("/proc/{process_id}/task/{thread_id}")).exists() {
                    if !has_raised_any {
                        return Err(error);
                    }
                    // NB: The user has as many raised threads or processes as RealtimeKit allows, so wait a while.
                    lower(thread_id);
                    latest_requests = vec![Instant::now(); MAX_REQUESTS_IN_WINDOW];
                }
                process.raised.remove(&thread_id);
            }
        }
    }
}

/// The main thread of the process, and the first one with each of the names.
fn find_threads(process_id: i32, names: &[&str]) -> io::Result<Vec<i32>> {
    let mut threads = HashMap::new();
    if !names.is_empty() {
        for entry in fs::read_dir(format!("/proc/{process_id}/task"))? {
            let entry = entry?;
            // NB: A thread can exit at any time.
            if let Ok(name) = fs::read_to_string(entry.path().join("comm"))
                && let Some(&name) = names.iter().find(|&&wanted| wanted == name.trim_end())
                && let Some(thread_id) = entry.file_name().to_str().and_then(|id| id.parse().ok())
            {
                threads.entry(name).or_insert(thread_id);
            }
        }
    }
    Ok(std::iter::once(process_id).chain(threads.into_values()).collect())
}

fn send(request: Request) {
    // NB: Nobody receives the request once RealtimeKit refused one.
    let _ = REQUESTS.get().map(|requests| requests.send(request));
}

/// Until this is called, no thread is raised.
#[unsafe(no_mangle)]
pub extern "C" fn frame_threads_enable_raising() {
    abort_on_panic(|| {
        let (sender, receiver) = channel();
        if REQUESTS.set(sender).is_err() {
            return;
        }
        let _ = thread::Builder::new().name("FrameThreads".to_owned()).spawn(move || {
            abort_on_panic(|| {
                let mut processes = HashMap::new();
                if let Err(error) = run(&receiver, &mut processes) {
                    // NB: eprintln!() panics if it cannot write.
                    let _ = writeln!(io::stderr(), "Not raising the threads that frames wait for: {error}");
                }
                processes.into_values().for_each(Process::lower);
            });
        });
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn frame_threads_raise_main_thread(process_id: i32) {
    abort_on_panic(|| send(Request::Raise(process_id, &[])));
}

#[unsafe(no_mangle)]
pub extern "C" fn frame_threads_raise_page_process(process_id: i32) {
    abort_on_panic(|| send(Request::Raise(process_id, &["Render", "Paint"])));
}

#[unsafe(no_mangle)]
pub extern "C" fn frame_threads_lower(process_id: i32) {
    abort_on_panic(|| send(Request::Lower(process_id)));
}
