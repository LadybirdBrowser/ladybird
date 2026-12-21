/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Operation, Request, Slots};
use std::collections::HashMap;
use std::ffi::c_void;
use std::io;

// Weight by recorded time so a burst of short-lived allocations does not
// dominate the average. Keep the peak even for events at the same timestamp.
#[derive(Default)]
struct Metric {
    integral: i128,
    peak: i64,
    end: i64,
}

impl Metric {
    fn observe(&mut self, bytes: i64, duration_ns: u64) {
        self.integral += i128::from(bytes) * i128::from(duration_ns);
        self.peak = self.peak.max(bytes);
        self.end = bytes;
    }

    fn print(&self, name: &str, duration_ns: u64) {
        let mean = self
            .integral
            .checked_div(i128::from(duration_ns))
            .unwrap_or(i128::from(self.end));
        println!("{name} in bytes, mean {mean}, peak {}, end {}", self.peak, self.end);
    }
}

unsafe extern "C" {
    fn replay_usable_size(pointer: *const c_void, requested_size: usize) -> usize;
}

// Count references to each page spanned by a live allocation. Pages can
// contain several blocks, and a single block can cover many pages.
#[derive(Default)]
struct Coverage {
    pages: HashMap<usize, usize>,
    requested: usize,
    usable: usize,
}

impl Coverage {
    fn update(&mut self, address: usize, size: usize, capacity: usize, page_size: usize, add: bool) {
        if add {
            self.requested += size;
            self.usable += capacity;
        } else {
            self.requested -= size;
            self.usable -= capacity;
        }
        if capacity == 0 {
            return;
        }
        for page in address / page_size..=(address + capacity - 1) / page_size {
            if add {
                *self.pages.entry(page).or_default() += 1;
            } else {
                let count = self.pages.get_mut(&page).unwrap();
                *count -= 1;
                if *count == 0 {
                    self.pages.remove(&page);
                }
            }
        }
    }
}

pub(super) fn fragmentation(requests: &[Request], end_ns: u64, slots: &mut Slots, page_size: usize) -> io::Result<()> {
    let mut sizes = vec![0; slots.0.len()];
    let mut coverage = Coverage::default();
    let mut gap = Metric::default();
    let mut slack = Metric::default();
    for (index, &request) in requests.iter().enumerate() {
        let slot = request.slot as usize;
        if !matches!(request.operation, Operation::Collect { .. }) {
            let old = slots.0[slot];
            if !old.is_null() {
                // SAFETY: Look up the old capacity before realloc or free can invalidate this slot.
                let capacity = unsafe { replay_usable_size(old, sizes[slot]) };
                coverage.update(old.addr(), sizes[slot], capacity, page_size, false);
            }
        }
        slots.perform(request, page_size)?;
        if !matches!(request.operation, Operation::Free | Operation::Collect { .. }) {
            let pointer = slots.0[slot];
            // SAFETY: The successful request just installed a live pointer.
            let capacity = unsafe { replay_usable_size(pointer, request.size) };
            if capacity < request.size {
                return Err(io::Error::other("allocation smaller than request"));
            }
            sizes[slot] = request.size;
            coverage.update(pointer.addr(), request.size, capacity, page_size, true);
        }
        let next = requests.get(index + 1).map_or(end_ns, |r| r.time_ns);
        let duration = next - request.time_ns;
        gap.observe((coverage.pages.len() * page_size - coverage.requested) as i64, duration);
        slack.observe((coverage.usable - coverage.requested) as i64, duration);
    }
    let duration = end_ns - requests[0].time_ns;
    gap.print("Live pages minus requested", duration);
    slack.print("Usable minus requested", duration);
    Ok(())
}

#[cfg(target_os = "linux")]
mod linux {
    use std::fs::File;
    use std::io;
    use std::os::unix::fs::FileExt;

    pub(super) fn parse(text: &str) -> io::Result<(i64, i64)> {
        let field = |key| {
            text.lines()
                .find_map(|line| line.strip_prefix(key))
                .and_then(|value| value.trim().strip_suffix("kB"))
                .and_then(|number| number.trim().parse::<i64>().ok())
                .and_then(|kib| kib.checked_mul(1024))
                .filter(|&bytes| bytes >= 0)
                .ok_or_else(|| io::Error::other(format!("invalid or missing {key} in smaps_rollup")))
        };
        let rss = field("Rss:")?;
        let lazy = field("LazyFree:")?;
        if lazy > rss {
            return Err(io::Error::other("LazyFree exceeds RSS"));
        }
        if field("Swap:")? != 0 {
            return Err(io::Error::other(
                "cannot measure resident memory reliably with swapped pages",
            ));
        }
        Ok((rss - lazy, rss))
    }

    pub(super) fn sample(file: &File) -> io::Result<(i64, i64)> {
        let mut bytes = [0; 4096];
        let length = file.read_at(&mut bytes, 0)?;
        parse(str::from_utf8(&bytes[..length]).map_err(io::Error::other)?)
    }
}

#[cfg(target_os = "linux")]
pub(super) fn footprint(requests: &[Request], end_ns: u64, slots: &mut Slots, page_size: usize) -> io::Result<()> {
    // Read the same process before and after the loop. The baseline includes
    // the validated requests and the populated slots, and no tracking table.
    let file = std::fs::File::open("/proc/self/smaps_rollup")?;
    let (base_effective, base_rss) = linux::sample(&file)?;
    let mut effective = Metric::default();
    let mut raw = Metric::default();
    let mut last_time = requests[0].time_ns;
    for (index, &request) in requests.iter().enumerate() {
        slots.perform(request, page_size)?;
        let next = requests.get(index + 1).map_or(end_ns, |r| r.time_ns);
        if next - last_time >= 100_000_000 || index + 1 == requests.len() {
            let (footprint, rss) = linux::sample(&file)?;
            effective.observe(footprint - base_effective, next - last_time);
            raw.observe(rss - base_rss, next - last_time);
            last_time = next;
        }
    }
    let duration = end_ns - requests[0].time_ns;
    effective.print("RSS minus LazyFree, change from baseline", duration);
    raw.print("RSS, change from baseline", duration);
    Ok(())
}

// phys_footprint is the figure macOS limits and reports for a process.
#[cfg(target_os = "macos")]
fn phys_footprint() -> io::Result<i64> {
    unsafe extern "C" {
        fn proc_pid_rusage(pid: libc::c_int, flavor: libc::c_int, buffer: *mut u64) -> libc::c_int;
    }
    const RUSAGE_INFO_V4: libc::c_int = 4;
    // ri_phys_footprint follows a 16-byte UUID and seven counters.
    const PHYS_FOOTPRINT: usize = 9;
    let mut info = [0u64; 64];
    // SAFETY: The buffer is larger than struct rusage_info_v4.
    if unsafe { proc_pid_rusage(libc::getpid(), RUSAGE_INFO_V4, info.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info[PHYS_FOOTPRINT] as i64)
}

#[cfg(target_os = "macos")]
pub(super) fn footprint(requests: &[Request], end_ns: u64, slots: &mut Slots, page_size: usize) -> io::Result<()> {
    let base = phys_footprint()?;
    let mut metric = Metric::default();
    let mut last_time = requests[0].time_ns;
    for (index, &request) in requests.iter().enumerate() {
        slots.perform(request, page_size)?;
        let next = requests.get(index + 1).map_or(end_ns, |r| r.time_ns);
        if next - last_time >= 100_000_000 || index + 1 == requests.len() {
            metric.observe(phys_footprint()? - base, next - last_time);
            last_time = next;
        }
    }
    metric.print("Physical footprint, change from baseline", end_ns - requests[0].time_ns);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_counts_shared_pages_once() {
        for page in [4096, 16384] {
            let mut coverage = Coverage::default();
            coverage.update(page, 5, 16, page, true);
            coverage.update(page + 16, page * 2, page * 2, page, true);
            assert_eq!(coverage.pages.len(), 3);
            assert_eq!(coverage.usable - coverage.requested, 11);
            coverage.update(page, 5, 16, page, false);
            assert_eq!(coverage.pages.len(), 3);
            coverage.update(page + 16, page * 2, page * 2, page, false);
            assert!(coverage.pages.is_empty());
            coverage.update(page, page, page, page, true);
            assert_eq!(coverage.pages.len(), 1);
        }
    }

    #[test]
    fn a_zero_duration_peak_does_not_change_the_average() {
        let mut metric = Metric::default();
        metric.observe(11, 3);
        metric.observe(111, 0);
        metric.observe(-2, 1);
        assert_eq!(metric.integral, 31);
        assert_eq!(metric.peak, 111);
        assert_eq!(metric.end, -2);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn requires_consistent_rollup_counters_without_swap() {
        let rss = "Rss:    40 kB\nLazyFree:  12 kB\nSwap:  0 kB\n";
        assert_eq!(linux::parse(rss).unwrap(), (28 * 1024, 40 * 1024));
        for bad in [
            rss.replace("12 kB", "55 kB"),
            rss.replace("12 kB", "-1 kB"),
            rss.replace("LazyFree:", "Other:"),
            rss.replace("Swap:  0", "Swap:  8"),
            rss.replace("40 kB", "40"),
        ] {
            assert!(linux::parse(&bad).is_err());
        }
    }
}
