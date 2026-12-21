/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use liballocator::Domain;
use std::collections::HashMap;
use std::io::{self, Read};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Operation {
    Allocate,
    Calloc,
    Aligned { log2_alignment: u8 },
    Reallocate,
    Free,
    Collect { force: bool },
}

#[derive(Clone, Copy, Debug)]
pub struct Request {
    pub time_ns: u64,
    pub size: usize,
    pub slot: u32,
    pub partition: Domain,
    pub operation: Operation,
}

#[derive(Default, Debug)]
pub struct Summary {
    pub end_ns: u64,
    pub operations: u64,
    pub failures: u64,
    pub rust_requests: Option<u64>,
    pub remote_frees: u64,
    pub slots: usize,
    pub live_bytes: usize,
    pub peak_bytes: usize,
}

struct LiveAllocation {
    slot: u32,
    size: usize,
    thread: u32,
}

// See Documentation/AllocationTracing.md. Use recorded addresses only as keys.
// Recycle a slot at each free so replay needs one pointer per simultaneously
// live allocation, independent of how many addresses the recorder visited.
pub fn read(mut input: impl Read, mut emit: impl FnMut(Request)) -> io::Result<Summary> {
    let mut magic = [0; 8];
    input.read_exact(&mut magic)?;
    let rust_requests = match &magic {
        b"AKTRACE1" => None,
        b"AKTRACE2" => Some(0),
        _ => return Err(io::Error::other("unknown allocation trace header")),
    };

    let mut live = HashMap::<u64, LiveAllocation>::new();
    let mut vacant = Vec::new();
    let mut summary = Summary {
        rust_requests,
        ..Summary::default()
    };
    let mut previous_time = 0;
    let mut index = 0u64;
    loop {
        index += 1;
        let error = |message: &str| io::Error::other(format!("event {index}: {message}"));
        let mut bytes = [0; 48];
        input.read_exact(&mut bytes).map_err(|e| match e.kind() {
            io::ErrorKind::UnexpectedEof => error("truncated trace or missing end marker"),
            _ => e,
        })?;
        let field = |offset: usize| u64::from_ne_bytes(bytes[offset..offset + 8].try_into().unwrap());
        let time_ns = field(0);
        let address = field(8);
        let size = field(16);
        let capacity = field(24);
        let argument = field(32);
        let thread = u32::from_ne_bytes(bytes[40..44].try_into().unwrap());
        let tag = bytes[44];
        let partition = Domain::try_from(bytes[45]).map_err(|_| error("unknown partition"))?;
        let flags = u16::from_ne_bytes([bytes[46], bytes[47]]);
        if flags != 0 && !(flags == 1 && summary.rust_requests.is_some() && matches!(tag, 2 | 3)) {
            return Err(error("invalid request flags"));
        }
        if time_ns < previous_time || thread == 0 {
            return Err(error("invalid timestamp or thread"));
        }
        previous_time = time_ns;
        if tag >= 4
            && (size != 0
                || capacity != 0
                || (tag != 5 && argument != 0)
                || partition != Domain::General
                || (tag != 4 && address != 0))
        {
            return Err(error("unexpected allocation fields"));
        }
        let operation = match tag {
            0 if argument == 0 => Operation::Allocate,
            1 => Operation::Calloc,
            2 if argument.is_power_of_two()
                && address.is_multiple_of(argument)
                && (address == 0 || argument <= isize::MAX as u64) =>
            {
                Operation::Aligned {
                    log2_alignment: argument.trailing_zeros() as u8,
                }
            }
            3 => Operation::Reallocate,
            4 if address != 0 => Operation::Free,
            5 if argument <= 1 => Operation::Collect { force: argument == 1 },
            6 => {
                if input.read(&mut [0])? != 0 {
                    return Err(error("data after end marker"));
                }
                summary.end_ns = time_ns;
                return Ok(summary);
            }
            _ => return Err(error("invalid operation or argument")),
        };

        let source = match operation {
            Operation::Free => address,
            Operation::Reallocate => argument,
            _ => 0,
        };
        // A failed realloc leaves the source live. Never replay a failure
        // since a different allocator could succeed and consume that source.
        if address == 0 && !matches!(operation, Operation::Collect { .. }) {
            if capacity != 0 || (source != 0 && !live.contains_key(&source)) {
                return Err(error("invalid failed allocation"));
            }
            summary.failures += 1;
            continue;
        }

        let size = if operation == Operation::Calloc {
            size.checked_mul(argument).ok_or_else(|| error("calloc overflow"))?
        } else {
            size
        };
        if capacity < size || capacity > isize::MAX as u64 || address.checked_add(capacity).is_none() {
            return Err(error("invalid size or capacity"));
        }
        let size = size as usize;
        let slot = if matches!(operation, Operation::Collect { .. }) {
            0
        } else if source != 0 {
            let allocation = live.remove(&source).ok_or_else(|| error("unknown source address"))?;
            summary.live_bytes -= allocation.size;
            if operation == Operation::Free {
                summary.remote_frees += u64::from(thread != allocation.thread);
                vacant.push(allocation.slot);
            }
            allocation.slot
        } else if let Some(slot) = vacant.pop() {
            slot
        } else {
            let slot = u32::try_from(summary.slots).map_err(|_| error("too many live allocations"))?;
            summary.slots += 1;
            slot
        };
        if !matches!(operation, Operation::Free | Operation::Collect { .. }) {
            if live.insert(address, LiveAllocation { slot, size, thread }).is_some() {
                return Err(error("duplicate live address"));
            }
            summary.live_bytes = summary
                .live_bytes
                .checked_add(size)
                .ok_or_else(|| error("live byte count overflow"))?;
            summary.peak_bytes = summary.peak_bytes.max(summary.live_bytes);
        }
        if let Some(count) = &mut summary.rust_requests {
            *count += u64::from(flags);
        }
        summary.operations += 1;
        emit(Request {
            time_ns,
            size,
            slot,
            partition,
            operation,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(tag: u8, address: u64, size: u64, argument: u64) -> [u8; 48] {
        let capacity = if address == 0 {
            0
        } else {
            size.saturating_mul(if tag == 1 { argument } else { 1 })
        };
        let mut bytes = [0; 48];
        for (field, value) in bytes
            .as_chunks_mut::<8>()
            .0
            .iter_mut()
            .zip([10, address, size, capacity, argument])
        {
            field.copy_from_slice(&value.to_ne_bytes());
        }
        bytes[40..44].copy_from_slice(&1u32.to_ne_bytes());
        bytes[44] = tag;
        bytes
    }

    fn trace(events: &[[u8; 48]]) -> Vec<u8> {
        let mut data = b"AKTRACE1".to_vec();
        data.extend_from_slice(events.as_flattened());
        data.extend(event(6, 0, 0, 0));
        data
    }

    #[test]
    fn failed_realloc_preserves_the_source_and_free_recycles_its_slot() {
        let mut free = event(4, 16, 0, 0);
        free[40..44].copy_from_slice(&2u32.to_ne_bytes());
        let data = trace(&[
            event(0, 8, 7, 0),
            event(1, 128, 5, 11),
            event(3, 0, u64::MAX, 8),
            event(3, 8, 21, 8),
            event(3, 16, 9, 8),
            free,
            event(2, 64, 0, 32),
            event(5, 0, 0, 0),
        ]);
        let mut requests = Vec::new();
        let summary = read(&data[..], |r| requests.push(r)).unwrap();
        assert_eq!(
            requests.iter().map(|r| r.slot).collect::<Vec<_>>(),
            [0, 1, 0, 0, 0, 0, 0]
        );
        assert_eq!(requests[1].size, 55);
        assert_eq!(requests[5].operation, Operation::Aligned { log2_alignment: 5 });
        assert_eq!(summary.slots, 2);
        assert_eq!(summary.failures, 1);
        assert_eq!(summary.remote_frees, 1);
        assert_eq!(summary.peak_bytes, 76);
        assert_eq!(summary.live_bytes, 55);
    }

    #[test]
    fn collection_preserves_the_mode_without_allocating_a_slot() {
        let mut data = trace(&[event(5, 0, 0, 0), event(5, 0, 0, 1)]);
        data[7] = b'2';
        let mut operations = Vec::new();
        let summary = read(&data[..], |r| operations.push(r.operation)).unwrap();
        assert_eq!(
            operations,
            [Operation::Collect { force: false }, Operation::Collect { force: true }]
        );
        assert_eq!(summary.slots, 0);
        assert!(read(&trace(&[event(5, 0, 0, 2)])[..], |_| {}).is_err());
    }

    #[test]
    fn only_successful_requests_occupy_slots() {
        let data = trace(&[
            event(0, 0, u64::MAX, 0),
            event(2, 0, u64::MAX, 1 << 63),
            event(1, 0, u64::MAX, 2),
            event(3, 0, 1, 0),
            event(3, 64, 13, 0),
            event(3, 96, 0, 64),
            event(4, 96, 0, 0),
        ]);
        let mut requests = Vec::new();
        let summary = read(&data[..], |r| requests.push(r)).unwrap();
        assert_eq!(summary.failures, 4);
        assert_eq!(summary.operations, 3);
        assert_eq!(summary.slots, 1);
        assert_eq!(summary.peak_bytes, 13);
        assert_eq!(summary.live_bytes, 0);
        assert_eq!(requests.len(), 3);
        assert!(requests.iter().all(|r| r.slot == 0));
    }

    #[test]
    fn rejects_inconsistent_lifetimes_and_sizes() {
        let allocate = event(0, 64, 17, 0);
        let free = event(4, 64, 0, 0);
        for events in [
            vec![free],
            vec![allocate, allocate],
            vec![allocate, free, free],
            vec![event(3, 128, 1, 64)],
            vec![event(3, 0, 1, 64)],
            vec![allocate, event(0, 96, 1, 0), event(3, 96, 1, 64)],
            vec![event(2, 0, 4, 3)],
            vec![event(1, 64, u64::MAX, 2)],
            vec![event(2, 64, 4, 3)],
            vec![event(2, 1 << 63, 4, 1 << 63)],
            vec![event(2, 64, 4, 128)],
            vec![event(0, u64::MAX, 2, 0)],
            vec![event(4, 0, 0, 0)],
            vec![event(5, 7, 0, 0)],
        ] {
            assert!(read(&trace(&events)[..], |_| {}).is_err(), "{events:?}");
        }
    }

    #[test]
    fn only_version_two_can_identify_rust_requests() {
        let mut aligned = event(2, 64, 32, 1);
        let mut data = trace(&[aligned]);
        assert_eq!(read(&data[..], |_| {}).unwrap().rust_requests, None);
        data[7] = b'2';
        assert_eq!(read(&data[..], |_| {}).unwrap().rust_requests, Some(0));

        aligned[46..].copy_from_slice(&1u16.to_ne_bytes());
        assert!(read(&trace(&[aligned])[..], |_| {}).is_err());
        let mut failed = event(3, 0, u64::MAX, 64);
        failed[46..].copy_from_slice(&1u16.to_ne_bytes());
        let mut data = trace(&[aligned, failed]);
        data[7] = b'2';
        assert_eq!(read(&data[..], |_| {}).unwrap().rust_requests, Some(1));

        for (mut bad, flags) in [
            (event(4, 64, 0, 0), 1u16),
            (event(0, 32, 8, 0), 1),
            (event(2, 32, 8, 8), 3),
        ] {
            bad[46..].copy_from_slice(&flags.to_ne_bytes());
            let mut data = trace(&[aligned, bad]);
            data[7] = b'2';
            assert!(read(&data[..], |_| {}).is_err());
        }
    }

    #[test]
    fn requires_a_complete_stream() {
        let mut data = trace(&[event(0, 64, 1, 0)]);
        for length in 0..data.len() {
            assert!(read(&data[..length], |_| {}).is_err());
        }
        for (byte, value) in [(44, 99), (45, 255), (47, 1)] {
            let mut bad = event(0, 64, 1, 0);
            bad[byte] = value;
            assert!(read(&trace(&[event(5, 0, 0, 0), bad])[..], |_| {}).is_err());
        }
        let mut bad = event(0, 64, 1, 0);
        bad[..8].fill(0);
        assert!(read(&trace(&[event(5, 0, 0, 0), bad])[..], |_| {}).is_err());
        data.push(0);
        assert!(read(&data[..], |_| {}).is_err());
    }
}
