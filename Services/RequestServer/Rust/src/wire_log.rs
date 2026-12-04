/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The wire-activity logging of the service, which Documentation/RequestServerWireLogging.md describes line by line.
//! All of it does nothing unless `REQUESTSERVER_WIRE_DEBUG` is on.

use core::ffi::{c_int, c_long};
use std::cell::Cell;
use std::time::{Duration, Instant};

use crate::curl;
use crate::curl_sys::*;
use crate::debug::REQUESTSERVER_WIRE_DEBUG;
use crate::request::RequestType;

const STALL_THRESHOLD: Duration = Duration::from_millis(100);

const TICK_GAP_THRESHOLD_IN_MILLISECONDS: u128 = 100;
const CURL_TIMER_ON_TIME_TOLERANCE_IN_MILLISECONDS: u128 = 50;
const CURL_CALL_THRESHOLD_IN_MILLISECONDS: u128 = 50;
const PIPE_BACK_PRESSURE_THRESHOLD_IN_MILLISECONDS: u128 = 50;

const BURST_WINDOW_IN_MILLISECONDS: u128 = 100;
const BURST_REPORT_THRESHOLD: u64 = 5;

fn kibibytes(bytes: u64) -> f64 {
    bytes as f64 / 1024.0
}

fn kibibytes_of_offset(bytes: curl_off_t) -> f64 {
    bytes as f64 / 1024.0
}

/// The whole milliseconds from one time to another, or -1 if either never came.
fn milliseconds_between(from: Option<Instant>, to: Option<Instant>) -> i64 {
    let (Some(from), Some(to)) = (from, to) else {
        return -1;
    };
    let milliseconds = |duration: Duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX);
    match to.checked_duration_since(from) {
        Some(duration) => milliseconds(duration),
        None => -milliseconds(from.duration_since(to)),
    }
}

/// Logs the `wire:` line of a transfer that libcurl is done with.
///
/// # Safety
///
/// `easy` must be null or an easy handle that is alive.
pub unsafe fn log_network_activity(
    url: &str,
    method: &[u8],
    easy: *mut CURL,
    curl_result_code: c_int,
    is_revalidation: bool,
    kind: RequestType,
) {
    if !REQUESTSERVER_WIRE_DEBUG {
        return;
    }
    if easy.is_null() {
        return;
    }

    let get_offset = |info| {
        let mut value: curl_off_t = 0;
        // SAFETY: The caller passes an easy handle that is alive, and the info is written as a curl_off_t.
        unsafe { curl_easy_getinfo(easy, info, &raw mut value) };
        value
    };
    let get_long = |info| {
        let mut value: c_long = 0;
        // SAFETY: The caller passes an easy handle that is alive, and the info is written as a long.
        unsafe { curl_easy_getinfo(easy, info, &raw mut value) };
        value
    };

    let http_status = get_long(CURLINFO_RESPONSE_CODE);
    let http_version = get_long(CURLINFO_HTTP_VERSION);

    let queue_time = get_offset(CURLINFO_QUEUE_TIME_T);
    let namelookup_time = get_offset(CURLINFO_NAMELOOKUP_TIME_T);
    let connect_time = get_offset(CURLINFO_CONNECT_TIME_T);
    let appconnect_time = get_offset(CURLINFO_APPCONNECT_TIME_T);
    let pretransfer_time = get_offset(CURLINFO_PRETRANSFER_TIME_T);
    let starttransfer_time = get_offset(CURLINFO_STARTTRANSFER_TIME_T);
    let total_time = get_offset(CURLINFO_TOTAL_TIME_T);
    let bytes_downloaded = get_offset(CURLINFO_SIZE_DOWNLOAD_T);
    let bytes_uploaded = get_offset(CURLINFO_SIZE_UPLOAD_T);
    let download_speed = get_offset(CURLINFO_SPEED_DOWNLOAD_T);

    // libcurl phase timings are cumulative from t=0, but skipped phases (e.g. DNS/TCP/TLS on a reused connection) are
    // reported as 0, breaking the monotonic ordering. Clamp each marker to the previous one so skipped phases yield a
    // 0-length delta instead of double-counting.
    let queue_marker = queue_time;
    let namelookup_marker = namelookup_time.max(queue_marker);
    let connect_marker = connect_time.max(namelookup_marker);
    let appconnect_marker = appconnect_time.max(connect_marker);
    let pretransfer_marker = pretransfer_time.max(appconnect_marker);
    let starttransfer_marker = starttransfer_time.max(pretransfer_marker);
    let total_marker = total_time.max(starttransfer_marker);

    let milliseconds = |microseconds: curl_off_t| microseconds as f64 / 1000.0;
    let queue_ms = milliseconds(queue_marker);
    let dns_ms = milliseconds(namelookup_marker - queue_marker);
    let tcp_ms = milliseconds(connect_marker - namelookup_marker);
    let tls_ms = milliseconds(appconnect_marker - connect_marker);
    let request_ms = milliseconds(pretransfer_marker - appconnect_marker);
    let wait_ms = milliseconds(starttransfer_marker - pretransfer_marker);
    let body_ms = milliseconds(total_marker - starttransfer_marker);
    let total_ms = milliseconds(total_marker);

    let http_version = match http_version {
        CURL_HTTP_VERSION_1_0 => "HTTP/1.0",
        CURL_HTTP_VERSION_1_1 => "HTTP/1.1",
        CURL_HTTP_VERSION_2_0 => "HTTP/2",
        CURL_HTTP_VERSION_3 => "HTTP/3",
        _ => "HTTP/?",
    };

    let kind_name = if curl_result_code != CURLE_OK {
        "FAIL"
    } else if is_revalidation && http_status == 304 {
        "REVAL-304"
    } else if is_revalidation {
        "REVAL-FULL"
    } else {
        "DOWNLOAD"
    };

    let background = if kind == RequestType::BackgroundRevalidation {
        " [bg]"
    } else {
        ""
    };
    let method = String::from_utf8_lossy(method);

    if curl_result_code != CURLE_OK {
        ak::dbgln!(
            "RequestServer wire: {kind_name}{background} {method} {url} -> error: {} (after {total_ms:.1} ms, wire {:.1} KiB)",
            curl::error_string(curl_result_code),
            kibibytes_of_offset(bytes_downloaded),
        );
        return;
    }

    let wire_kibibytes_per_second_during_body = if body_ms > 0.0 {
        kibibytes_of_offset(bytes_downloaded) / (body_ms / 1000.0)
    } else {
        0.0
    };

    ak::dbgln!(
        "RequestServer wire: {kind_name}{background} {method} {url} {http_version} -> {http_status} | wire {:.1} KiB sent {:.1} KiB | total {total_ms:.1} ms = queue {queue_ms:.1} + dns {dns_ms:.1} + tcp {tcp_ms:.1} + tls {tls_ms:.1} + req {request_ms:.1} + wait {wait_ms:.1} + body {body_ms:.1} | wire {:.1} KiB/s avg, {wire_kibibytes_per_second_during_body:.1} KiB/s during body",
        kibibytes_of_offset(bytes_downloaded),
        kibibytes_of_offset(bytes_uploaded),
        kibibytes_of_offset(download_speed),
    );
}

/// A step of a request on its way to libcurl and back, which the `wire^:` line accounts for.
#[derive(Clone, Copy)]
pub enum LifecycleEvent {
    DnsStarted,
    DnsCompleted,
    CookieStarted,
    CookieCompleted,
    CurlAdded,
    CompleteObserved,
}

/// What a request saw of its transfer, for the `wire+:`, `wire++:` and `wire^:` lines. A request only has one while
/// the logging is on.
#[derive(Default)]
pub struct WireStats {
    // Decoded-side (sampled as the response body arrives, after curl decompresses)
    first_chunk_at: Option<Instant>,
    last_chunk_at: Option<Instant>,
    chunk_count: u64,
    total_decoded_bytes: u64,
    min_chunk_bytes: u64,
    max_chunk_bytes: u64,
    sum_inter_chunk_gaps: Duration,
    max_inter_chunk_gap: Duration,
    stall_count_100ms: u64,
    max_stall_started_at: Duration,
    bytes_at_max_stall: u64,

    // Wire-side (sampled in CURLOPT_XFERINFOFUNCTION, before decompression)
    first_wire_byte_at: Option<Instant>,
    last_wire_byte_at: Option<Instant>,
    last_wire_dlnow: curl_off_t,
    max_wire_gap: Duration,
    max_wire_stall_started_at: Duration,
    wire_bytes_at_max_stall: curl_off_t,
    wire_stall_count_100ms: u64,

    // Internal-pipeline lifecycle (set by the state machine of the request). Lets us see how much wall time we burned
    // in our own code paths (cache lookup, our DNS resolver, cookie IPC, curl setup) before libcurl ever saw the
    // request.
    created_at: Option<Instant>,
    dns_started_at: Option<Instant>,
    dns_completed_at: Option<Instant>,
    cookie_started_at: Option<Instant>,
    cookie_completed_at: Option<Instant>,
    curl_added_at: Option<Instant>,
    complete_observed_at: Option<Instant>,

    // Back-pressure of the client on the pipe that the response body goes out through. Updated when the pipe is full,
    // which is when the client isn't draining it fast enough (typically because its main thread is busy parsing,
    // running JS, etc.). `current_pressure_window_started` is set on entry to a back-pressure window and cleared when
    // we resume writing.
    current_pressure_window_started: Option<Instant>,
    total_pipe_back_pressure: Duration,
    pipe_back_pressure_events: u64,
    max_buffered_bytes: usize,
}

impl WireStats {
    /// Starts the stats of a request that was just created, if they are kept at all.
    pub fn create_if_enabled() -> Option<Box<Self>> {
        REQUESTSERVER_WIRE_DEBUG.then(|| {
            Box::new(Self {
                min_chunk_bytes: u64::MAX,
                created_at: Some(Instant::now()),
                ..Self::default()
            })
        })
    }

    pub fn mark_lifecycle_event(&mut self, event: LifecycleEvent) {
        if !REQUESTSERVER_WIRE_DEBUG {
            return;
        }
        let field = match event {
            LifecycleEvent::DnsStarted => &mut self.dns_started_at,
            LifecycleEvent::DnsCompleted => &mut self.dns_completed_at,
            LifecycleEvent::CookieStarted => &mut self.cookie_started_at,
            LifecycleEvent::CookieCompleted => &mut self.cookie_completed_at,
            LifecycleEvent::CurlAdded => &mut self.curl_added_at,
            LifecycleEvent::CompleteObserved => &mut self.complete_observed_at,
        };
        *field = Some(Instant::now());
    }

    /// Takes note of a piece of the decoded response body.
    pub fn record_chunk(&mut self, bytes: usize) {
        if !REQUESTSERVER_WIRE_DEBUG {
            return;
        }
        let now = Instant::now();
        let bytes = bytes as u64;

        match (self.first_chunk_at, self.last_chunk_at) {
            (Some(first_chunk_at), Some(last_chunk_at)) => {
                let gap = now - last_chunk_at;
                self.sum_inter_chunk_gaps += gap;
                if gap > self.max_inter_chunk_gap {
                    self.max_inter_chunk_gap = gap;
                    self.max_stall_started_at = last_chunk_at - first_chunk_at;
                    self.bytes_at_max_stall = self.total_decoded_bytes;
                }
                if gap > STALL_THRESHOLD {
                    self.stall_count_100ms += 1;
                }
            }
            _ => self.first_chunk_at = Some(now),
        }

        self.last_chunk_at = Some(now);
        self.chunk_count += 1;
        self.total_decoded_bytes += bytes;
        self.min_chunk_bytes = self.min_chunk_bytes.min(bytes);
        self.max_chunk_bytes = self.max_chunk_bytes.max(bytes);
    }

    /// Takes note of how many bytes of the response libcurl has read from the network so far.
    pub fn record_wire_progress(&mut self, download_now: curl_off_t) {
        if !REQUESTSERVER_WIRE_DEBUG {
            return;
        }
        if download_now <= 0 || download_now == self.last_wire_dlnow {
            return;
        }

        let now = Instant::now();
        let first_wire_byte_at = *self.first_wire_byte_at.get_or_insert(now);
        if let Some(last_wire_byte_at) = self.last_wire_byte_at {
            let gap = now - last_wire_byte_at;
            if gap > self.max_wire_gap {
                self.max_wire_gap = gap;
                self.max_wire_stall_started_at = last_wire_byte_at - first_wire_byte_at;
                self.wire_bytes_at_max_stall = self.last_wire_dlnow;
            }
            if gap > STALL_THRESHOLD {
                self.wire_stall_count_100ms += 1;
            }
        }
        self.last_wire_byte_at = Some(now);
        self.last_wire_dlnow = download_now;
    }

    /// Takes note that the pipe to the client takes bytes again, if it was full, and logs how long it was if that was
    /// long.
    pub fn pipe_takes_bytes(&mut self, method: &[u8], url: &str) {
        if !REQUESTSERVER_WIRE_DEBUG {
            return;
        }
        let Some(window_started) = self.current_pressure_window_started.take() else {
            return;
        };
        let window = window_started.elapsed();
        self.total_pipe_back_pressure += window;
        if window.as_millis() > PIPE_BACK_PRESSURE_THRESHOLD_IN_MILLISECONDS {
            ak::dbgln!(
                "RequestServer wire-pipe-pressure: {} {url} unblocked after {} ms (peak buffered={} bytes); WebContent likely behind",
                String::from_utf8_lossy(method),
                window.as_millis(),
                self.max_buffered_bytes,
            );
        }
    }

    /// Takes note that the pipe to the client is full, with this many bytes of the response waiting for it.
    pub fn pipe_is_full(&mut self, method: &[u8], url: &str, buffered_bytes: usize) {
        if !REQUESTSERVER_WIRE_DEBUG {
            return;
        }
        if self.current_pressure_window_started.is_none() {
            self.current_pressure_window_started = Some(Instant::now());
            self.pipe_back_pressure_events += 1;
            ak::dbgln!(
                "RequestServer wire-pipe-pressure: {} {url} pipe full, buffering={buffered_bytes} bytes",
                String::from_utf8_lossy(method),
            );
        }
        self.max_buffered_bytes = self.max_buffered_bytes.max(buffered_bytes);
    }

    /// Logs the `wire+:`, `wire++:` and `wire^:` lines of a transfer that libcurl is done with.
    pub fn log(&self) {
        if !REQUESTSERVER_WIRE_DEBUG {
            return;
        }
        if self.chunk_count == 0 {
            return;
        }

        let decoded_span_ms = match (self.first_chunk_at, self.last_chunk_at) {
            (Some(first_chunk_at), Some(last_chunk_at)) => (last_chunk_at - first_chunk_at).as_millis(),
            _ => 0,
        };
        let average_gap_ms = if self.chunk_count > 1 {
            self.sum_inter_chunk_gaps.as_micros() as f64 / 1000.0 / (self.chunk_count - 1) as f64
        } else {
            0.0
        };
        let average_chunk_bytes = self.total_decoded_bytes / self.chunk_count;
        let decoded_kibibytes_per_second = if decoded_span_ms > 0 {
            kibibytes(self.total_decoded_bytes) / (decoded_span_ms as f64 / 1000.0)
        } else {
            0.0
        };

        ak::dbgln!(
            "RequestServer wire+:  decoded chunks={} bytes={:.1} KiB span={decoded_span_ms} ms thru={decoded_kibibytes_per_second:.1} KiB/s | gap avg={average_gap_ms:.1} ms max={} ms stalls(>100ms)={} | worst gap began at +{} ms after {:.1} KiB decoded | chunk bytes avg={average_chunk_bytes} min={} max={}",
            self.chunk_count,
            kibibytes(self.total_decoded_bytes),
            self.max_inter_chunk_gap.as_millis(),
            self.stall_count_100ms,
            self.max_stall_started_at.as_millis(),
            kibibytes(self.bytes_at_max_stall),
            self.min_chunk_bytes,
            self.max_chunk_bytes,
        );

        if let (Some(first_wire_byte_at), Some(last_wire_byte_at)) = (self.first_wire_byte_at, self.last_wire_byte_at) {
            let wire_span_ms = (last_wire_byte_at - first_wire_byte_at).as_millis();
            let wire_kibibytes_per_second = if wire_span_ms > 0 {
                kibibytes_of_offset(self.last_wire_dlnow) / (wire_span_ms as f64 / 1000.0)
            } else {
                0.0
            };
            let compression_ratio = if self.last_wire_dlnow > 0 {
                self.total_decoded_bytes as f64 / self.last_wire_dlnow as f64
            } else {
                0.0
            };
            ak::dbgln!(
                "RequestServer wire++: wire bytes={:.1} KiB span={wire_span_ms} ms thru={wire_kibibytes_per_second:.1} KiB/s | wire max gap={} ms stalls(>100ms)={} | worst wire gap began at +{} ms after {:.1} KiB on the wire | compression={compression_ratio:.2}x",
                kibibytes_of_offset(self.last_wire_dlnow),
                self.max_wire_gap.as_millis(),
                self.wire_stall_count_100ms,
                self.max_wire_stall_started_at.as_millis(),
                kibibytes_of_offset(self.wire_bytes_at_max_stall),
            );
        }

        // wire^: pre-network time spent inside RequestServer (cache + our DNS resolver + cookie IPC + curl setup), and
        // the gap between the wire going quiet and us actually emitting this log entry. Useful to see if a long
        // "total" was actually our pipeline rather than the network.
        if self.created_at.is_none() {
            return;
        }

        // Cache + Init + WaitForCache: from creation to start of DNS lookup.
        let pre_dns_ms = milliseconds_between(self.created_at, self.dns_started_at);
        // Our DNS resolver (note: distinct from libcurl's `dns` field, which is 0 because we pre-resolve and pass via
        // CURLOPT_RESOLVE).
        let our_dns_ms = milliseconds_between(self.dns_started_at, self.dns_completed_at);
        // Cookie IPC round-trip to the UI process.
        let cookie_ms = milliseconds_between(self.cookie_started_at, self.cookie_completed_at);
        // Time from the last completed pre-network step to curl_multi_add_handle.
        let last_pre_curl = self.cookie_completed_at.or(self.dns_completed_at).or(self.created_at);
        let curl_setup_ms = milliseconds_between(last_pre_curl, self.curl_added_at);
        let pre_curl_total_ms = milliseconds_between(self.created_at, self.curl_added_at);

        // Drain delay: time between the last byte arriving and the completion being drained from libcurl. Non-zero
        // would mean we noticed completion later than curl did.
        let last_activity = self.last_wire_byte_at.or(self.last_chunk_at);
        let drain_delay_ms = milliseconds_between(last_activity, self.complete_observed_at);

        let format_ms = |milliseconds: i64| {
            if milliseconds < 0 {
                "-".to_owned()
            } else {
                milliseconds.to_string()
            }
        };

        let back_pressure_summary = if self.pipe_back_pressure_events > 0 {
            format!(
                " | pipe back-pressure events={} total={} ms peak-buffered={} bytes",
                self.pipe_back_pressure_events,
                self.total_pipe_back_pressure.as_millis(),
                self.max_buffered_bytes,
            )
        } else {
            String::new()
        };

        ak::dbgln!(
            "RequestServer wire^:  internal pre-curl={} ms = cache+init {} + our-dns {} + cookie {} + curl-setup {} | drain delay {} ms{back_pressure_summary}",
            format_ms(pre_curl_total_ms),
            format_ms(pre_dns_ms),
            format_ms(our_dns_ms),
            format_ms(cookie_ms),
            format_ms(curl_setup_ms),
            format_ms(drain_delay_ms),
        );
    }
}

/// Finds the times that the thread of the service spent away from the events that it handles, for the `wire-stall:`
/// lines. Every handler of an event says that it runs, and a long time between two of them is a stall.
#[derive(Default)]
pub struct EventLoopWatch {
    /// When a handler last ran, and which.
    last_tick: Cell<Option<(Instant, &'static str)>>,
    /// When libcurl last asked for its timer to go off. If `curl-timer-fired` then runs close to that time, the gap is
    /// by design (libcurl's heartbeat) and no stall is logged.
    curl_timer_due_at: Cell<Option<Instant>>,
}

impl EventLoopWatch {
    pub fn note_event_tick(&self, label: &'static str) {
        if !REQUESTSERVER_WIRE_DEBUG {
            return;
        }
        let now = Instant::now();
        if let Some((last_tick_at, last_tick_label)) = self.last_tick.get() {
            let gap = (now - last_tick_at).as_millis();
            if gap > TICK_GAP_THRESHOLD_IN_MILLISECONDS {
                let curl_timer_fired_on_schedule = label == "curl-timer-fired"
                    && self.curl_timer_due_at.get().is_some_and(|due_at| {
                        let overshoot = if now >= due_at { now - due_at } else { due_at - now };
                        overshoot.as_millis() <= CURL_TIMER_ON_TIME_TOLERANCE_IN_MILLISECONDS
                    });
                if !curl_timer_fired_on_schedule {
                    ak::dbgln!(
                        "RequestServer wire-stall: {gap} ms event-loop gap before '{label}' (previous handler: '{last_tick_label}')"
                    );
                }
            }
        }
        self.last_tick.set(Some((now, label)));
    }

    pub fn set_curl_timer_due_at(&self, due_at: Option<Instant>) {
        self.curl_timer_due_at.set(due_at);
    }

    /// Takes note that the timer of libcurl went off, which is an event like any other.
    pub fn curl_timer_fired(&self) {
        self.note_event_tick("curl-timer-fired");
        self.curl_timer_due_at.set(None);
    }

    /// Makes a call into libcurl, and logs how long it took if that was long enough to hold everything else up.
    pub fn time_curl_call<Result>(&self, label: &str, call: impl FnOnce() -> Result) -> Result {
        if !REQUESTSERVER_WIRE_DEBUG {
            return call();
        }
        let start = Instant::now();
        let result = call();
        let elapsed_ms = start.elapsed().as_millis();
        if elapsed_ms > CURL_CALL_THRESHOLD_IN_MILLISECONDS {
            ak::dbgln!(
                "RequestServer wire-stall: curl call '{label}' took {elapsed_ms} ms (synchronous in event loop)"
            );
        }
        result
    }
}

/// Counts the requests that a client starts in a tight window, for the `wire-burst:` line, which shows a client that
/// asks for a page worth of requests in one go.
#[derive(Default)]
pub struct BurstCounter {
    window_started_at: Cell<Option<Instant>>,
    requests_in_window: Cell<u64>,
}

impl BurstCounter {
    pub fn note_request_started(&self, client_id: i32) {
        if !REQUESTSERVER_WIRE_DEBUG {
            return;
        }
        let now = Instant::now();
        if self
            .window_started_at
            .get()
            .is_some_and(|window_started_at| (now - window_started_at).as_millis() < BURST_WINDOW_IN_MILLISECONDS)
        {
            self.requests_in_window.set(self.requests_in_window.get() + 1);
            return;
        }

        if self.requests_in_window.get() > BURST_REPORT_THRESHOLD {
            ak::dbgln!(
                "RequestServer wire-burst: client {client_id} sent {} requests in <{BURST_WINDOW_IN_MILLISECONDS} ms",
                self.requests_in_window.get(),
            );
        }
        self.window_started_at.set(Some(now));
        self.requests_in_window.set(1);
    }
}
