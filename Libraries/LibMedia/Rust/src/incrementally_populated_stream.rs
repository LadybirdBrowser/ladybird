/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use crate::media_stream::{
    Availability, AvailableRangesChangeObserver, ByteRange, MediaStream, MediaStreamCursor, MediaStreamCursorControl,
    ReadBlocked, ReadBlockedChangeHandler, StreamSeekMode,
};
use ak::dbgln;
use ak::time::{Duration, MonotonicTime};
use libcore_rust::event_loop_handle::EventLoopHandle;
use std::collections::BTreeMap;
use std::ops::Bound;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};

const PRECEDING_DATA_SIZE: u64 = 1024;
const FORWARD_REQUEST_THRESHOLD: u64 = 1024 * 1024;
const CURSOR_ACTIVE_TIME: Duration = Duration::from_milliseconds(50);

// Invoked to request data at a particular offset. If the stream is idle and nothing is blocked on data, this will
// be invoked without an offset. It is invoked on the originating event loop.
pub type DataRequestCallback = Box<dyn Fn(Option<u64>) + Send + Sync>;

struct DataChunk {
    offset: u64,
    data: Vec<u8>,
}

impl DataChunk {
    fn new(offset: u64, data: Vec<u8>) -> Self {
        Self { offset, data }
    }

    fn offset(&self) -> u64 {
        self.offset
    }

    fn size(&self) -> u64 {
        self.data.len() as u64
    }

    fn end(&self) -> u64 {
        self.offset().wrapping_add(self.size())
    }
}

type Chunks = BTreeMap<u64, DataChunk>;

fn find_largest_not_above(chunks: &Chunks, key: u64) -> Option<&DataChunk> {
    chunks.range(..=key).next_back().map(|(_, chunk)| chunk)
}

fn find_smallest_not_below(chunks: &Chunks, key: u64) -> Option<&DataChunk> {
    chunks.range(key..).next().map(|(_, chunk)| chunk)
}

fn find_smallest_above(chunks: &Chunks, key: u64) -> Option<&DataChunk> {
    chunks
        .range((Bound::Excluded(key), Bound::Unbounded))
        .next()
        .map(|(_, chunk)| chunk)
}

struct CursorShared {
    // NB: Other cursors read this under the lock of the stream, but its own thread moves it without the lock. It only
    //     steers where the next request starts, so it needs no ordering.
    position: AtomicUsize,
    // Set from any thread under the stream's mutex, which orders it against the blocked read; only the reading
    // thread clears it, between its reads.
    aborted: AtomicBool,
    is_blocking: AtomicBool,
}

struct CursorEntry {
    shared: Arc<CursorShared>,
    blocked: bool,
    read_blocked_change_handler: Option<ReadBlockedChangeHandler>,
    active_timeout: MonotonicTime,

    // The chunk and stream state that this cursor last chose a request position for. Reads within that chunk are
    // skipped until the state changes, since the choice would be the same.
    request_decided_chunk_offset: Option<u64>,
    request_decided_generation: u64,
}

struct State {
    cursors: Vec<CursorEntry>,

    chunks: Chunks,
    expected_size: Option<u64>,
    closed: bool,
    missing_data_is_permanently_unavailable: bool,

    available_ranges_change_observer: Option<AvailableRangesChangeObserver>,

    callback_event_loop: Option<EventLoopHandle>,
    data_request_callback: Option<Arc<dyn Fn(Option<u64>) + Send + Sync>>,
    currently_requested_position: Option<u64>,
    current_append_head: u64,
    last_appended_chunk_end: u64,
    may_idle: bool,
    // Changes whenever anything that the choice of request position depends on changes.
    request_state_generation: u64,
}

impl State {
    fn cursor(&self, shared: &Arc<CursorShared>) -> &CursorEntry {
        self.cursors
            .iter()
            .find(|cursor| Arc::ptr_eq(&cursor.shared, shared))
            .unwrap()
    }

    fn cursor_mut(&mut self, shared: &Arc<CursorShared>) -> &mut CursorEntry {
        self.cursors
            .iter_mut()
            .find(|cursor| Arc::ptr_eq(&cursor.shared, shared))
            .unwrap()
    }

    fn note_request_state_changed_while_locked(&mut self) {
        self.request_state_generation = self.request_state_generation.wrapping_add(1);
    }
}

pub struct IncrementallyPopulatedStream {
    weak_self: Weak<IncrementallyPopulatedStream>,
    mutex: Mutex<State>,
    state_changed: Condvar,
}

impl IncrementallyPopulatedStream {
    pub fn create_empty() -> Arc<IncrementallyPopulatedStream> {
        Arc::new_cyclic(|weak_self| IncrementallyPopulatedStream {
            weak_self: weak_self.clone(),
            mutex: Mutex::new(State {
                cursors: Vec::new(),
                chunks: Chunks::new(),
                expected_size: None,
                closed: false,
                missing_data_is_permanently_unavailable: false,
                available_ranges_change_observer: None,
                callback_event_loop: None,
                data_request_callback: None,
                currently_requested_position: Some(0),
                current_append_head: 0,
                last_appended_chunk_end: 0,
                may_idle: false,
                request_state_generation: 1,
            }),
            state_changed: Condvar::new(),
        })
    }

    pub fn create_from_data(data: &[u8]) -> Arc<IncrementallyPopulatedStream> {
        let stream = Self::create_empty();
        stream.add_chunk_at(0, data);
        stream.close();
        assert!(stream.size() == data.len() as u64);
        stream
    }

    pub fn create_from_buffer(buffer: &[u8]) -> Arc<IncrementallyPopulatedStream> {
        Self::create_from_data(buffer)
    }

    // Like create_from_data(), but the stream keeps the data as its one chunk instead of copying it.
    pub fn create_from_owned_data(data: Vec<u8>) -> Arc<IncrementallyPopulatedStream> {
        assert!(!data.is_empty());
        let size = data.len() as u64;
        let stream = Self::create_empty();
        {
            let mut state = stream.lock();
            state.current_append_head = size;
            state.last_appended_chunk_end = size;
            state.chunks.insert(0, DataChunk::new(0, data));
        }
        stream.close();
        assert!(stream.size() == size);
        stream
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.mutex.lock().unwrap()
    }

    pub fn set_data_request_callback(&self, event_loop: EventLoopHandle, callback: Option<DataRequestCallback>) {
        let mut state = self.lock();
        state.note_request_state_changed_while_locked();

        let Some(callback) = callback else {
            state.callback_event_loop = None;
            state.data_request_callback = None;
            return;
        };

        state.callback_event_loop = Some(event_loop);
        state.data_request_callback = Some(Arc::from(callback));
    }

    pub fn add_chunk_at(&self, offset: u64, mut data: &[u8]) {
        assert!(!data.is_empty());

        let mut state = self.lock();

        let Some(checked_new_chunk_end) = offset.checked_add(data.len() as u64) else {
            dbgln!(
                "IncrementallyPopulatedStream: Ignoring {} bytes at {} that would end past the representable size",
                data.len(),
                offset
            );
            return;
        };

        if state.closed && checked_new_chunk_end > state.expected_size.unwrap() {
            let stream_end = state.expected_size.unwrap();
            let dropped_start = offset.max(stream_end);
            dbgln!(
                "IncrementallyPopulatedStream: Ignoring {} bytes at {} appended past the end of the closed stream at {}",
                offset.wrapping_add(data.len() as u64).wrapping_sub(dropped_start),
                dropped_start,
                stream_end
            );
            if offset >= stream_end {
                return;
            }
            data = &data[..stream_end.wrapping_sub(offset) as usize];
        }

        let new_chunk_end = offset.wrapping_add(data.len() as u64);
        state.current_append_head = new_chunk_end;
        state.last_appended_chunk_end = new_chunk_end;

        let mut previous_chunk =
            find_largest_not_above(&state.chunks, offset).map(|chunk| (chunk.offset(), chunk.end()));

        // Add a new chunk to the collection if there's no overlapping previous chunk.
        if previous_chunk.is_none_or(|(_, previous_chunk_end)| previous_chunk_end < offset) {
            let new_chunk = DataChunk::new(offset, data.to_vec());
            state.chunks.insert(offset, new_chunk);
            previous_chunk = find_largest_not_above(&state.chunks, offset).map(|chunk| (chunk.offset(), chunk.end()));
        } else if let Some((_, previous_chunk_end)) = previous_chunk
            && previous_chunk_end >= new_chunk_end
        {
            // The chunk is fully covered by the existing chunk, skip until after it.
            self.begin_new_request_while_locked(&mut state, previous_chunk_end);
            return;
        }

        let (chunk_offset, _) = previous_chunk.unwrap();
        {
            let chunk = state.chunks.get_mut(&chunk_offset).unwrap();
            let buffer = &mut chunk.data;

            // Expand the existing chunk to contain this new data.
            buffer.resize(new_chunk_end.wrapping_sub(chunk_offset) as usize, 0);
            let offset_in_chunk = offset.wrapping_sub(chunk_offset) as usize;
            buffer[offset_in_chunk..][..data.len()].copy_from_slice(data);
        }

        // Join the chunk to any following intersecting chunks.
        loop {
            let chunk_end = state.chunks[&chunk_offset].end();
            let Some(next_chunk_offset) = find_smallest_above(&state.chunks, chunk_offset).map(DataChunk::offset)
            else {
                break;
            };
            if next_chunk_offset > chunk_end {
                break;
            }
            let next_chunk = state.chunks.remove(&next_chunk_offset).unwrap();
            let chunk = state.chunks.get_mut(&chunk_offset).unwrap();
            let joined_chunk_end = chunk.end().max(next_chunk.end());
            let buffer = &mut chunk.data;
            buffer.resize(joined_chunk_end.wrapping_sub(chunk_offset) as usize, 0);
            let offset_in_chunk = next_chunk.offset().wrapping_sub(chunk_offset) as usize;
            buffer[offset_in_chunk..][..next_chunk.data.len()].copy_from_slice(&next_chunk.data);
        }

        let chunk_end = state.chunks[&chunk_offset].end();
        if chunk_end != new_chunk_end {
            self.begin_new_request_while_locked(&mut state, chunk_end);
        }
        self.state_changed.notify_all();
        Self::notify_available_ranges_changed_while_locked(&state);
    }

    pub fn remove_byte_range(&self, start: u64, end: u64) {
        assert!(start < end);

        let mut state = self.lock();

        let mut chunk_offset = find_largest_not_above(&state.chunks, start)
            .filter(|chunk| chunk.end() > start)
            .or_else(|| find_smallest_not_below(&state.chunks, start))
            .map(DataChunk::offset);

        while let Some(current_chunk_offset) = chunk_offset
            && current_chunk_offset < end
        {
            let chunk = state.chunks.remove(&current_chunk_offset).unwrap();
            chunk_offset = find_smallest_above(&state.chunks, current_chunk_offset).map(DataChunk::offset);
            let chunk_start = chunk.offset();
            let chunk_end = chunk.end();

            if chunk_start < start {
                let left_size = start.wrapping_sub(chunk_start) as usize;
                state.chunks.insert(
                    chunk_start,
                    DataChunk::new(chunk_start, chunk.data[..left_size].to_vec()),
                );
            }

            if chunk_end > end {
                let right_offset_in_chunk = end.wrapping_sub(chunk_start) as usize;
                state
                    .chunks
                    .insert(end, DataChunk::new(end, chunk.data[right_offset_in_chunk..].to_vec()));
            }
        }

        state.note_request_state_changed_while_locked();
        self.state_changed.notify_all();
        Self::notify_available_ranges_changed_while_locked(&state);
    }

    pub fn close(&self) {
        let mut state = self.lock();
        state.expected_size = Some(state.last_appended_chunk_end);
        state.closed = true;
        state.note_request_state_changed_while_locked();
        self.state_changed.notify_all();
        Self::notify_available_ranges_changed_while_locked(&state);
    }

    // Reads that would wait for missing data fail as permanently unavailable from then on.
    pub fn make_missing_data_permanently_unavailable(&self) {
        let mut state = self.lock();
        state.missing_data_is_permanently_unavailable = true;
        self.state_changed.notify_all();
    }

    fn notify_available_ranges_changed_while_locked(state: &State) {
        if let Some(observer) = &state.available_ranges_change_observer {
            observer();
        }
    }

    pub fn size(&self) -> u64 {
        let state = self
            .state_changed
            .wait_while(self.lock(), |state| {
                state.expected_size.is_none() && !state.missing_data_is_permanently_unavailable
            })
            .unwrap();
        if let Some(expected_size) = state.expected_size {
            return expected_size;
        }
        let last_chunk = find_largest_not_above(&state.chunks, u64::MAX);
        last_chunk.map_or(0, DataChunk::end)
    }

    pub fn set_expected_size(&self, expected_size: u64) {
        let mut state = self.lock();
        if state.expected_size == Some(expected_size) {
            return;
        }
        state.expected_size = Some(expected_size);
        state.note_request_state_changed_while_locked();
        self.state_changed.notify_all();
        Self::notify_available_ranges_changed_while_locked(&state);
    }

    fn begin_new_request_while_locked(&self, state: &mut State, position: u64) {
        if state.callback_event_loop.is_none() || state.may_idle {
            return;
        }
        if Some(position) == state.currently_requested_position {
            return;
        }

        state.currently_requested_position = Some(position);
        state.current_append_head = position;
        state.note_request_state_changed_while_locked();

        if let Some(expected_size) = state.expected_size
            && position >= expected_size
        {
            return;
        }

        self.dispatch_data_request_while_locked(state, Some(position));
    }

    fn a_cursor_is_blocked_while_locked(state: &State) -> bool {
        state.cursors.iter().any(|cursor| cursor.blocked)
    }

    fn stop_request_if_idle_while_locked(&self, state: &mut State) {
        if !state.may_idle
            || state.currently_requested_position.is_none()
            || Self::a_cursor_is_blocked_while_locked(state)
        {
            return;
        }
        state.currently_requested_position = None;
        state.note_request_state_changed_while_locked();
        self.dispatch_data_request_while_locked(state, None);
    }

    fn dispatch_data_request_while_locked(&self, state: &State, position: Option<u64>) {
        let Some(callback_event_loop) = &state.callback_event_loop else {
            return;
        };
        let stream = self.weak_self.upgrade().unwrap();
        callback_event_loop.deferred_invoke(move || {
            let data_request_callback = stream.lock().data_request_callback.clone();
            if let Some(data_request_callback) = data_request_callback {
                data_request_callback(position);
            }
        });
    }

    pub fn set_may_idle(&self, may_idle: bool) {
        let mut state = self.lock();
        if state.may_idle == may_idle {
            return;
        }
        state.may_idle = may_idle;
        state.note_request_state_changed_while_locked();
        if may_idle {
            self.stop_request_if_idle_while_locked(&mut state);
            return;
        }
        if state.currently_requested_position.is_some() || !Self::a_cursor_is_blocked_while_locked(&state) {
            return;
        }
        let request_position = Self::select_request_position_while_locked(&state, u64::MAX);
        self.begin_new_request_while_locked(&mut state, request_position);
    }

    fn select_request_position_while_locked(state: &State, position: u64) -> u64 {
        let now = MonotonicTime::now_coarse();
        let mut request_position = adjust_request_position(position);
        if let Some(chunk) = find_largest_not_above(&state.chunks, position) {
            request_position = chunk.end().max(request_position);
        }
        for other_cursor in &state.cursors {
            if !other_cursor.shared.is_blocking.load(Ordering::Relaxed) {
                continue;
            }
            if now >= other_cursor.active_timeout && !other_cursor.blocked {
                continue;
            }
            let other_position = other_cursor.shared.position.load(Ordering::Relaxed) as u64;
            if other_position < request_position {
                let other_cursor_chunk = find_largest_not_above(&state.chunks, other_position);
                if let Some(other_cursor_chunk) = other_cursor_chunk
                    && other_cursor_chunk.end() >= other_position
                {
                    request_position = other_cursor_chunk.end();
                    continue;
                }
                request_position = other_position;
            }
        }
        request_position
    }

    fn check_if_data_is_available_or_begin_request_while_locked(
        &self,
        state: &mut State,
        cursor: &Arc<CursorShared>,
        position: u64,
        length: u64,
    ) -> bool {
        let chunk = find_largest_not_above(&state.chunks, position).map(|chunk| (chunk.offset(), chunk.end()));
        let mut data_is_available = state.closed && position >= state.expected_size.unwrap();
        if let Some((chunk_offset, chunk_end)) = chunk {
            assert!(position >= chunk_offset);
            let mut end = position.saturating_add(length);
            if state.closed && end > state.expected_size.unwrap() {
                end = state.expected_size.unwrap();
            }
            data_is_available = end <= chunk_end;
        }

        if !cursor.is_blocking.load(Ordering::Relaxed) {
            return data_is_available;
        }

        // A read that has to wait depends on its own position, so only reads that can be satisfied reuse a decision.
        let request_state_generation = state.request_state_generation;
        let cursor_entry = state.cursor(cursor);
        let request_decision_is_current = chunk.is_some()
            && data_is_available
            && cursor_entry.request_decided_chunk_offset == chunk.map(|(chunk_offset, _)| chunk_offset)
            && cursor_entry.request_decided_generation == request_state_generation;
        if !request_decision_is_current {
            state.cursor_mut(cursor).active_timeout = MonotonicTime::now_coarse() + CURSOR_ACTIVE_TIME;
            let request_position = Self::select_request_position_while_locked(state, position);
            if state
                .currently_requested_position
                .is_none_or(|currently_requested_position| currently_requested_position > request_position)
                || request_position > state.current_append_head.wrapping_add(FORWARD_REQUEST_THRESHOLD)
            {
                self.begin_new_request_while_locked(state, request_position);
            }
            if let Some((chunk_offset, _)) = chunk {
                let request_state_generation = state.request_state_generation;
                let cursor_entry = state.cursor_mut(cursor);
                cursor_entry.request_decided_chunk_offset = Some(chunk_offset);
                cursor_entry.request_decided_generation = request_state_generation;
            }
        }

        data_is_available
    }

    fn bytes_in_chunk_while_locked(state: &State, position: u64, maximum_size: usize) -> &[u8] {
        let Some(chunk) = find_largest_not_above(&state.chunks, position) else {
            return &[];
        };

        if position >= chunk.end() {
            return &[];
        }

        assert!(position >= chunk.offset());
        let mut end = position.saturating_add(maximum_size as u64);
        let mut copy_size = maximum_size;
        if end > chunk.end() {
            end = chunk.end();
            copy_size = end.wrapping_sub(position) as usize;
        }

        let offset_in_chunk = position.wrapping_sub(chunk.offset()) as usize;
        &chunk.data[offset_in_chunk..][..copy_size]
    }

    fn read_from_chunks_while_locked(state: &State, position: u64, bytes: &mut [u8]) -> usize {
        let source = Self::bytes_in_chunk_while_locked(state, position, bytes.len());
        bytes[..source.len()].copy_from_slice(source);
        source.len()
    }

    fn wait_for_data_while_locked<'a>(
        &'a self,
        mut state: MutexGuard<'a, State>,
        cursor: &Arc<CursorShared>,
        position: u64,
        length: u64,
    ) -> (MutexGuard<'a, State>, DecoderErrorOr<()>) {
        let mut notified_blocked = false;
        let mut data_is_permanently_unavailable = false;
        while !cursor.aborted.load(Ordering::Relaxed) && cursor.is_blocking.load(Ordering::Relaxed) {
            if self.check_if_data_is_available_or_begin_request_while_locked(&mut state, cursor, position, length) {
                break;
            }
            if state.missing_data_is_permanently_unavailable {
                data_is_permanently_unavailable = true;
                break;
            }

            let cursor_entry = state.cursor_mut(cursor);
            cursor_entry.blocked = true;
            if !notified_blocked {
                notified_blocked = true;
                if let Some(read_blocked_change_handler) = &mut cursor_entry.read_blocked_change_handler {
                    read_blocked_change_handler(ReadBlocked::Yes);
                }
            }
            state = self.state_changed.wait(state).unwrap();
            state.cursor_mut(cursor).blocked = false;
        }

        if notified_blocked {
            self.stop_request_if_idle_while_locked(&mut state);
            if let Some(read_blocked_change_handler) = &mut state.cursor_mut(cursor).read_blocked_change_handler {
                read_blocked_change_handler(ReadBlocked::No);
            }
        }

        if cursor.aborted.load(Ordering::Relaxed) {
            return (
                state,
                Err(DecoderError::with_description(
                    DecoderErrorCategory::Aborted,
                    "Blocking read was aborted",
                )),
            );
        }
        if data_is_permanently_unavailable {
            return (
                state,
                Err(DecoderError::with_description(
                    DecoderErrorCategory::PermanentlyUnavailable,
                    "The data will never arrive",
                )),
            );
        }
        (state, Ok(()))
    }

    fn read_at(&self, cursor: &Arc<CursorShared>, position: usize, bytes: &mut [u8]) -> DecoderErrorOr<usize> {
        let state = self.lock();
        let (state, result) = self.wait_for_data_while_locked(state, cursor, position as u64, bytes.len() as u64);
        result?;

        if state.closed && position as u64 >= state.expected_size.unwrap() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::EndOfStream,
                "Blocking read reached end of stream",
            ));
        }

        if bytes.is_empty() {
            return Ok(0);
        }

        Ok(Self::read_from_chunks_while_locked(&state, position as u64, bytes))
    }

    fn wait_for_every_byte_while_locked<'a>(
        &'a self,
        state: MutexGuard<'a, State>,
        cursor: &Arc<CursorShared>,
        position: usize,
        length: usize,
    ) -> (MutexGuard<'a, State>, DecoderErrorOr<()>) {
        let extends_past_the_expected_size = |state: &State| {
            state.expected_size.is_some_and(|expected_size| {
                position as u64 >= expected_size || length as u64 > expected_size.wrapping_sub(position as u64)
            })
        };
        if extends_past_the_expected_size(&state) {
            return (
                state,
                Err(DecoderError::with_description(
                    DecoderErrorCategory::EndOfStream,
                    "The bytes extend past the end of the stream",
                )),
            );
        }

        let (mut state, result) = self.wait_for_data_while_locked(state, cursor, position as u64, length as u64);
        if result.is_err() {
            return (state, result);
        }

        if extends_past_the_expected_size(&state) {
            return (
                state,
                Err(DecoderError::with_description(
                    DecoderErrorCategory::EndOfStream,
                    "The bytes extend past the end of the stream",
                )),
            );
        }
        if !cursor.is_blocking.load(Ordering::Relaxed)
            && !self.check_if_data_is_available_or_begin_request_while_locked(
                &mut state,
                cursor,
                position as u64,
                length as u64,
            )
        {
            return (
                state,
                Err(DecoderError::with_description(
                    DecoderErrorCategory::NeedsMoreInput,
                    "The bytes are not all present",
                )),
            );
        }
        (state, Ok(()))
    }

    fn read_bytes_at(&self, cursor: &Arc<CursorShared>, position: usize, length: usize) -> DecoderErrorOr<Box<[u8]>> {
        let state = self.lock();
        let (state, result) = self.wait_for_every_byte_while_locked(state, cursor, position, length);
        result?;

        let mut buffer = Vec::new();
        crate::decoder_try_alloc!(buffer.try_reserve_exact(length));
        let source = Self::bytes_in_chunk_while_locked(&state, position as u64, length);
        assert!(source.len() == length);
        buffer.extend_from_slice(source);
        Ok(buffer.into_boxed_slice())
    }

    fn discard_at(&self, cursor: &Arc<CursorShared>, position: usize, length: usize) -> DecoderErrorOr<()> {
        let state = self.lock();
        let (_state, result) = self.wait_for_every_byte_while_locked(state, cursor, position, length);
        result
    }
}

fn adjust_request_position(position: u64) -> u64 {
    if position > PRECEDING_DATA_SIZE {
        return position.wrapping_sub(PRECEDING_DATA_SIZE);
    }
    0
}

impl MediaStream for IncrementallyPopulatedStream {
    fn create_cursor(&self) -> Box<dyn MediaStreamCursor> {
        Box::new(Cursor::new(self.weak_self.upgrade().unwrap()))
    }

    fn availability(&self) -> Availability {
        let state = self.lock();
        let mut ranges = Vec::new();
        for chunk in state.chunks.values() {
            ranges.push(ByteRange {
                start: chunk.offset() as usize,
                end: chunk.end() as usize,
            });
        }
        Availability {
            byte_ranges: ranges,
            expected_size: state.expected_size,
            is_closed: state.closed,
        }
    }

    fn expected_size(&self) -> Option<u64> {
        let state = self.lock();
        state.expected_size
    }

    fn is_closed(&self) -> bool {
        let state = self.lock();
        state.closed
    }

    fn set_available_ranges_change_observer(&self, observer: Option<AvailableRangesChangeObserver>) {
        let mut state = self.lock();
        state.available_ranges_change_observer = observer;
    }
}

struct CursorControl {
    stream: Arc<IncrementallyPopulatedStream>,
    shared: Arc<CursorShared>,
}

impl CursorControl {
    fn new(stream: Arc<IncrementallyPopulatedStream>) -> Self {
        let shared = Arc::new(CursorShared {
            position: AtomicUsize::new(0),
            aborted: AtomicBool::new(false),
            is_blocking: AtomicBool::new(true),
        });
        {
            let mut state = stream.lock();
            state.cursors.push(CursorEntry {
                shared: shared.clone(),
                blocked: false,
                read_blocked_change_handler: None,
                active_timeout: MonotonicTime::default(),
                request_decided_chunk_offset: None,
                request_decided_generation: 0,
            });
            state.note_request_state_changed_while_locked();
        }
        Self { stream, shared }
    }
}

impl Drop for CursorControl {
    fn drop(&mut self) {
        let mut state = self.stream.lock();
        let index = state
            .cursors
            .iter()
            .position(|cursor| Arc::ptr_eq(&cursor.shared, &self.shared));
        assert!(index.is_some());
        state.cursors.remove(index.unwrap());
        state.note_request_state_changed_while_locked();
    }
}

impl MediaStreamCursorControl for CursorControl {
    fn abort(&self) {
        let _state = self.stream.lock();
        self.shared.aborted.store(true, Ordering::Relaxed);
        self.stream.state_changed.notify_all();
    }

    fn reset_abort(&self) {
        self.shared.aborted.store(false, Ordering::Relaxed);
    }

    fn is_aborted(&self) -> bool {
        self.shared.aborted.load(Ordering::Relaxed)
    }

    fn set_blocked_change_handler(&self, handler: Option<ReadBlockedChangeHandler>) {
        let mut state = self.stream.lock();
        state.cursor_mut(&self.shared).read_blocked_change_handler = handler;
    }
}

pub struct Cursor {
    control: Arc<CursorControl>,
}

impl Cursor {
    fn new(stream: Arc<IncrementallyPopulatedStream>) -> Self {
        Self {
            control: Arc::new(CursorControl::new(stream)),
        }
    }

    fn stream(&self) -> &IncrementallyPopulatedStream {
        &self.control.stream
    }

    fn shared(&self) -> &Arc<CursorShared> {
        &self.control.shared
    }
}

impl MediaStreamCursor for Cursor {
    fn set_is_blocking(&mut self, blocking: bool) {
        self.shared().is_blocking.store(blocking, Ordering::Relaxed);
    }

    fn seek(&mut self, offset: i64, mode: StreamSeekMode) -> DecoderErrorOr<()> {
        let position = match mode {
            StreamSeekMode::SetPosition => Some(offset),
            StreamSeekMode::FromCurrentPosition => (self.position() as i64).checked_add(offset),
            StreamSeekMode::FromEndPosition => ak::math::clamp_to::<i64, _>(self.blocking_size()).checked_add(offset),
        };
        let Some(position) = position.filter(|position| *position >= 0) else {
            return Err(DecoderError::corrupted("Seek target lies outside the stream"));
        };

        self.shared().position.store(position as usize, Ordering::Relaxed);
        Ok(())
    }

    fn read_into(&mut self, bytes: &mut [u8]) -> DecoderErrorOr<usize> {
        let read_count = self.stream().read_at(self.shared(), self.position(), bytes)?;
        self.shared().position.fetch_add(read_count, Ordering::Relaxed);
        Ok(read_count)
    }

    fn read_bytes(&mut self, size: usize) -> DecoderErrorOr<Box<[u8]>> {
        if size == 0 {
            return Ok(Box::default());
        }

        let buffer = self.stream().read_bytes_at(self.shared(), self.position(), size)?;
        self.shared().position.fetch_add(size, Ordering::Relaxed);
        Ok(buffer)
    }

    fn read_and_discard(&mut self, size: usize) -> DecoderErrorOr<()> {
        if size == 0 {
            return Ok(());
        }

        if size > (i64::MAX as usize).wrapping_sub(self.position()) {
            return Err(DecoderError::corrupted("Discarded bytes extend outside the stream"));
        }

        self.stream().discard_at(self.shared(), self.position(), size)?;
        self.shared().position.fetch_add(size, Ordering::Relaxed);
        Ok(())
    }

    fn position(&self) -> usize {
        self.shared().position.load(Ordering::Relaxed)
    }

    fn size(&self) -> Option<u64> {
        self.stream().expected_size()
    }

    fn blocking_size(&self) -> usize {
        self.stream().size() as usize
    }

    fn control(&self) -> Arc<dyn MediaStreamCursorControl> {
        self.control.clone()
    }
}

#[cfg(test)]
mod tests;
