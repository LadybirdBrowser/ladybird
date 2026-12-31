/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::containers::isobmff::box_types::MOVIE_FRAGMENT_BOX;
use crate::containers::isobmff::boxes::{
    CompositionOffsetEntry, Movie, SampleTables, SampleToChunkEntry, TimeToSampleEntry, TrackEntry,
    TrackFragmentContext, TrackFragmentContexts,
};
use crate::containers::isobmff::fragment_sample_iterator::{FragmentSampleIterator, Sample};
use crate::containers::isobmff::reader::Reader;
use crate::containers::isobmff::streamer::Streamer;
use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use crate::media_stream::MediaStreamCursor;
use ak::time::Duration;
use std::sync::Arc;

// A constant-sized cursor over shared sample tables. Copies are cheap seek bookmarks.
#[derive(Clone, Debug)]
pub struct SampleTableIterator {
    tables: Arc<SampleTables>,
    sample_count: u32,
    sample_index: u32,
    time_index: u32,
    time_remaining: u32,
    delta: u32,
    composition_index: u32,
    composition_remaining: u32,
    composition_offset: i64,
    chunk_index: u32,
    chunk_run_index: u32,
    chunk_remaining: u32,
    samples_per_chunk: u32,
    description_index: u32,
    next_chunk_run: u32,
    sync_index: u32,
    next_sync_sample: u32,
    data_position: usize,
    decode_time: i64,
}

impl SampleTableIterator {
    fn new(tables: Arc<SampleTables>) -> Self {
        Self {
            tables,
            sample_count: 0,
            sample_index: 0,
            time_index: 0,
            time_remaining: 0,
            delta: 0,
            composition_index: 0,
            composition_remaining: 0,
            composition_offset: 0,
            chunk_index: 0,
            chunk_run_index: 0,
            chunk_remaining: 0,
            samples_per_chunk: 0,
            description_index: 0,
            next_chunk_run: 1,
            sync_index: 0,
            next_sync_sample: 0,
            data_position: 0,
            decode_time: 0,
        }
    }

    fn times(&self) -> &[TimeToSampleEntry] {
        self.tables.time_to_sample.as_deref().unwrap_or_default()
    }

    fn compositions(&self) -> &[CompositionOffsetEntry] {
        self.tables.composition_offsets.as_deref().unwrap_or_default()
    }

    fn chunks(&self) -> &[SampleToChunkEntry] {
        self.tables.sample_to_chunk.as_deref().unwrap_or_default()
    }

    fn offsets(&self) -> &[u64] {
        self.tables.chunk_offsets.as_deref().unwrap_or_default()
    }

    fn sync(&self) -> &[u32] {
        self.tables.sync_samples.as_deref().unwrap_or_default()
    }

    pub fn create(track: &TrackEntry) -> DecoderErrorOr<SampleTableIterator> {
        let mut iterator = SampleTableIterator::new(track.sample_tables.clone());
        if let Some(sample_sizes) = &iterator.tables.sample_sizes {
            iterator.sample_count = sample_sizes.sample_count;
        } else if track.sample_table_entry_count != 0 {
            return Err(DecoderError::corrupted("Missing sample sizes"));
        }
        Ok(iterator)
    }

    pub fn next(&mut self, track: &TrackEntry) -> DecoderErrorOr<Option<Sample>> {
        if self.sample_index == self.sample_count {
            if self.time_index as usize != self.times().len()
                || self.composition_index as usize != self.compositions().len()
                || self.chunk_index as usize != self.offsets().len()
                || self.chunk_run_index as usize != self.chunks().len()
                || self.sync_index as usize != self.sync().len()
            {
                return Err(DecoderError::corrupted("Sample tables contain unused entries"));
            }
            return Ok(None);
        }
        if self.time_remaining == 0 {
            if self.time_index as usize == self.times().len() {
                return Err(DecoderError::corrupted("Sample timing table ended early"));
            }
            let entry = self.times()[self.time_index as usize];
            self.time_index = self.time_index.wrapping_add(1);
            self.time_remaining = entry.sample_count;
            self.delta = entry.sample_delta;
            if self.time_remaining == 0 || self.time_remaining > self.sample_count.wrapping_sub(self.sample_index) {
                return Err(DecoderError::corrupted("Invalid sample timing run length"));
            }
        }
        if self.tables.composition_offsets.is_some() && self.composition_remaining == 0 {
            if self.composition_index as usize == self.compositions().len() {
                return Err(DecoderError::corrupted("Composition offset table ended early"));
            }
            let entry = self.compositions()[self.composition_index as usize];
            self.composition_index = self.composition_index.wrapping_add(1);
            self.composition_remaining = entry.sample_count;
            self.composition_offset = entry.sample_offset;
            if self.composition_remaining == 0
                || self.composition_remaining > self.sample_count.wrapping_sub(self.sample_index)
            {
                return Err(DecoderError::corrupted("Invalid composition offset run length"));
            }
        }
        if self.chunk_remaining == 0 {
            if self.chunk_index as usize == self.offsets().len() {
                return Err(DecoderError::corrupted("Chunk offset table ended early"));
            }
            self.chunk_index = self.chunk_index.wrapping_add(1);
            if self.chunk_index == self.next_chunk_run {
                if self.chunk_run_index as usize == self.chunks().len() {
                    return Err(DecoderError::corrupted("Sample to chunk table ended early"));
                }
                let entry = self.chunks()[self.chunk_run_index as usize];
                self.chunk_run_index = self.chunk_run_index.wrapping_add(1);
                if entry.first_chunk != self.chunk_index {
                    return Err(DecoderError::corrupted("Invalid first chunk in sample to chunk table"));
                }
                self.samples_per_chunk = entry.samples_per_chunk;
                self.description_index = entry.sample_description_index;
                if self.samples_per_chunk == 0
                    || track
                        .sample_entry_for_description_index(self.description_index)
                        .is_none()
                {
                    return Err(DecoderError::corrupted("Invalid sample to chunk entry"));
                }
                self.next_chunk_run = 0;
                if (self.chunk_run_index as usize) < self.chunks().len() {
                    self.next_chunk_run = self.chunks()[self.chunk_run_index as usize].first_chunk;
                    if self.next_chunk_run <= self.chunk_index || self.next_chunk_run as usize > self.offsets().len() {
                        return Err(DecoderError::corrupted("Sample to chunk entries are out of order"));
                    }
                }
            }
            self.chunk_remaining = self.samples_per_chunk;
            if self.chunk_remaining > self.sample_count.wrapping_sub(self.sample_index) {
                return Err(DecoderError::corrupted("Chunk contains too many samples"));
            }
            let offset = self.offsets()[self.chunk_index.wrapping_sub(1) as usize];
            if offset > i64::MAX as u64 {
                return Err(DecoderError::corrupted("Chunk offset is too large"));
            }
            self.data_position = offset as usize;
        }
        let size = self
            .tables
            .sample_sizes
            .as_ref()
            .unwrap()
            .size_of_sample(self.sample_index);
        if self.tables.sync_samples.is_some()
            && self.next_sync_sample <= self.sample_index
            && (self.sync_index as usize) < self.sync().len()
        {
            let next = self.sync()[self.sync_index as usize];
            self.sync_index = self.sync_index.wrapping_add(1);
            if next <= self.next_sync_sample || next > self.sample_count {
                return Err(DecoderError::corrupted("Invalid sync sample number"));
            }
            self.next_sync_sample = next;
        }
        let decode_time = self
            .decode_time
            .saturating_add(track.composition_to_presentation_offset);
        let pts = decode_time.saturating_add(self.composition_offset);
        let presentation_time = Duration::from_time_units(pts, 1, track.timescale);
        let sample = Sample {
            track_id: track.track_id,
            sample_description_index: self.description_index,
            decode_timestamp: Duration::from_time_units(decode_time, 1, track.timescale),
            presentation_timestamp: presentation_time,
            duration: Duration::from_time_units(pts.saturating_add(i64::from(self.delta)), 1, track.timescale)
                - presentation_time,
            is_sync_sample: self.tables.sync_samples.is_none()
                || self.next_sync_sample == self.sample_index.wrapping_add(1),
            data_position: self.data_position,
            data_size: size as usize,
        };
        let end = self.data_position.checked_add(size as usize);
        let Some(end) = end.filter(|end| *end <= i64::MAX as usize) else {
            return Err(DecoderError::corrupted("Sample data offset overflow"));
        };
        self.data_position = end;
        self.decode_time = self.decode_time.saturating_add(i64::from(self.delta));
        self.sample_index = self.sample_index.wrapping_add(1);
        self.time_remaining = self.time_remaining.wrapping_sub(1);
        self.chunk_remaining = self.chunk_remaining.wrapping_sub(1);
        if self.composition_remaining != 0 {
            self.composition_remaining = self.composition_remaining.wrapping_sub(1);
        }
        Ok(Some(sample))
    }

    pub fn next_decode_time(&self) -> i64 {
        self.decode_time
    }
}

// Delivers a track's moov samples followed by its moof samples, in decode order.
#[derive(Clone, Debug)]
pub struct SampleIterator {
    track: Arc<TrackEntry>,
    table: SampleTableIterator,
    contexts: TrackFragmentContexts,
    fragment: Option<FragmentSampleIterator>,
    next_box: usize,
    finished_table: bool,
    finished: bool,
}

impl SampleIterator {
    fn new(
        track: Arc<TrackEntry>,
        table: SampleTableIterator,
        contexts: TrackFragmentContexts,
        movie_end: usize,
        has_fragments: bool,
    ) -> Self {
        Self {
            track,
            table,
            contexts,
            fragment: None,
            next_box: movie_end,
            finished_table: false,
            finished: !has_fragments,
        }
    }

    pub fn create(movie: &Movie, track_id: u32, movie_end: usize) -> DecoderErrorOr<SampleIterator> {
        let Some(track) = movie.tracks.get(track_id) else {
            return Err(DecoderError::corrupted("Unknown track"));
        };
        let table = SampleTableIterator::create(track)?;
        let mut contexts = TrackFragmentContexts::new();
        for (id, entry) in movie.tracks.iter() {
            contexts.insert(
                id,
                TrackFragmentContext {
                    timescale: entry.timescale,
                    composition_to_presentation_offset: entry.composition_to_presentation_offset,
                    sample_description_count: entry.sample_entries.len(),
                    sample_defaults: entry.fragment_defaults,
                    next_decode_time: ak::math::clamp_to::<i64, _>(entry.duration.unwrap_or(0)),
                },
            );
        }
        Ok(SampleIterator::new(
            track.clone(),
            table,
            contexts,
            movie_end,
            movie.has_movie_extends_box,
        ))
    }

    fn roll_distance_for_last_sample(&self) -> Option<i16> {
        if self.finished_table {
            return None;
        }
        let tables = &self.table.tables;
        let mut index = self.table.sample_index.checked_sub(1)?;
        for group in tables.roll_groups.as_ref()? {
            if index < group.sample_count {
                let description = group.group_description_index.checked_sub(1)?;
                return tables.roll_distances.as_ref()?.get(description as usize).copied();
            }
            index = index.wrapping_sub(group.sample_count);
        }
        None
    }

    pub fn seek_to_preroll(&mut self, cursor: &dyn MediaStreamCursor) -> DecoderErrorOr<Option<Sample>> {
        let Some(distance) = self.roll_distance_for_last_sample().filter(|distance| *distance < 0) else {
            return Ok(None);
        };
        // Roll distance counts packets in decode order, which need not have equal durations.
        let start = self
            .table
            .sample_index
            .saturating_sub(1)
            .saturating_sub(u32::from(distance.unsigned_abs()));
        let control = cursor.control();
        self.table = SampleTableIterator::create(&self.track)?;
        for _ in 0..start {
            if control.is_aborted() {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::Aborted,
                    "Sample iteration aborted",
                ));
            }
            self.table.next(&self.track)?;
        }
        self.table.next(&self.track)
    }

    // Reads through the cursor given, which every call for one iterator must share.
    pub fn next(&mut self, cursor: &mut dyn MediaStreamCursor) -> DecoderErrorOr<Option<Sample>> {
        if cursor.control().is_aborted() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Aborted,
                "Sample iteration aborted",
            ));
        }
        let mut stream = Streamer::new(cursor);
        if !self.finished_table {
            let mut table = self.table.clone();
            let sample = table.next(&self.track)?;
            self.table = table;
            if sample.is_some() {
                return Ok(sample);
            }
            self.contexts.get_mut(&self.track.track_id).unwrap().next_decode_time = self.table.next_decode_time();
            self.finished_table = true;
        }
        while !self.finished {
            if stream.cursor().control().is_aborted() {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::Aborted,
                    "Sample iteration aborted",
                ));
            }
            if let Some(fragment) = &mut self.fragment
                && fragment.has_next()
            {
                let sample = fragment.peek();
                fragment.advance();
                if sample.track_id == self.track.track_id {
                    return Ok(Some(sample));
                }
                continue;
            }
            if let Some(size) = stream.cursor().size()
                && self.next_box as u64 >= size
            {
                self.finished = true;
                break;
            }
            stream.seek_to_position(self.next_box)?;
            let header = Reader::read_box_header(&mut stream)?;
            let Some(end_position) = header.end_position() else {
                // A box extending to EOF cannot be followed by another fragment.
                self.finished = true;
                break;
            };
            if header.r#type == MOVIE_FRAGMENT_BOX {
                let fragment = Reader::parse_movie_fragment_box(&mut stream, &header, &self.contexts)?;
                for run in &fragment.track_runs {
                    self.contexts.get_mut(&run.track_id).unwrap().next_decode_time = run.end_decode_time();
                }
                self.fragment = Some(FragmentSampleIterator::new(fragment));
            }
            self.next_box = end_position;
        }
        Ok(None)
    }
}
