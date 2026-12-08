/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::reader::{
    MAXIMUM_PAGE_SIZE, PacketAssembler, Page, PageHeader, PageHeaderReadResult, PageIterator, PageReadFailure,
    StreamIdentification, build_codec_initialization_data, identify_stream, is_header_packet, is_theora_keyframe,
};
use crate::codec_id::CodecID;
use crate::codecs::audio_packet_duration_parser::AudioPacketDurationParser;
use crate::coded_frame::CodedFrame;
use crate::container_id::{ContainerID, ContainerMimeType};
use crate::containers::cached_byte_ranges::{self, CachedByteRange, CachedByteRanges, CachedRange, CachedRangeChange};
use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use crate::decoder_try_alloc;
use crate::demuxer::{
    self, CursorTrackControl, Demuxer, DemuxerSeekOptions, DemuxerSeekResult, DemuxerTrackControl, DemuxerTrackReader,
    ScanStateChangeHandler,
};
use crate::demuxer_scan_state::DemuxerScanState;
use crate::demuxer_scan_thread::DemuxerScanThread;
use crate::frame_flags::FrameFlags;
use crate::media_stream::{Availability, MediaStream, MediaStreamCursor, SharedCursor};
use crate::seek_mode::SeekMode;
use crate::time_ranges::{BufferedRangesScan, TimeRanges};
use crate::track::Track;
use crate::track_type::TrackType;
use ak::time::Duration;
use libcore_rust::event_loop_handle::EventLoopHandle;
use std::borrow::BorrowMut;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;

const MAXIMUM_SEEK_PROBE_COUNT: usize = 16;
const MAXIMUM_RESYNC_BYTES_PER_SCAN: usize = 4 * MIB;
// Header packets may contain large cover images.
const MAXIMUM_LINK_HEADER_BYTE_COUNT: usize = 64 * MIB;
const MAXIMUM_LINK_STREAM_COUNT: usize = 64;
const MAXIMUM_SCANNED_STREAM_COUNT: usize = 16 * KIB;
// The last pages of a file may belong to streams without a time, such as one we don't read, so a few are searched.
const MAXIMUM_TAIL_PROBE_WINDOW_COUNT: usize = 4;
// Opus needs this much audio decoded ahead of a position before its output converges there.
const OPUS_SEEK_PREROLL: Duration = Duration::from_milliseconds(80);
const SEEK_LEAD: Duration = Duration::from_milliseconds(500);

fn copy_bytes(bytes: &[u8]) -> DecoderErrorOr<Box<[u8]>> {
    let mut copy = Vec::new();
    decoder_try_alloc!(copy.try_reserve_exact(bytes.len()));
    copy.extend_from_slice(bytes);
    Ok(copy.into_boxed_slice())
}

#[derive(Clone, Debug, Default)]
struct StreamDescription {
    serial_number: u32,
    identification: Option<StreamIdentification>,
}

#[derive(Debug, Default)]
struct LinkStream {
    serial_number: u32,
    identification: Option<StreamIdentification>,
    beginning_page: PageHeader,
    codec_initialization_data: Box<[u8]>,
}

#[derive(Debug, Default)]
struct StreamHeaderReader {
    stream: LinkStream,
    assembler: PacketAssembler,
    packets: Vec<Box<[u8]>>,
    complete: bool,
}

impl StreamHeaderReader {
    fn needs_more_pages(&self) -> bool {
        self.stream.identification.is_some() && !self.complete
    }

    fn consume(&mut self, page: &Page) -> DecoderErrorOr<()> {
        if page.header.begins_stream() {
            self.stream.serial_number = page.header.serial_number;
            self.stream.beginning_page = page.header;
            if let Some(packet) = page.first_complete_packet() {
                let identification = identify_stream(packet);
                match identification {
                    Err(error) => {
                        if error.category() != DecoderErrorCategory::Corrupted {
                            return Err(error);
                        }
                    }
                    Ok(identification) => {
                        self.stream.identification = identification;
                    }
                }
            }
        }
        if !self.needs_more_pages() {
            return Ok(());
        }

        let completed_packets = self.assembler.take_completed_packets(page);
        let completed_packets = match completed_packets {
            Err(error) => {
                if error.category() != DecoderErrorCategory::Corrupted {
                    return Err(error);
                }
                self.stream.identification = None;
                return Ok(());
            }
            Ok(completed_packets) => completed_packets,
        };
        let identification = self.stream.identification.unwrap();
        for packet in completed_packets {
            if identification.header_packet_count == 0 && !is_header_packet(&identification, &packet) {
                self.complete = true;
                break;
            }
            self.packets.push(packet);
            if identification.header_packet_count != 0
                && self.packets.len() >= identification.header_packet_count as usize
            {
                self.complete = true;
                break;
            }
        }
        if self.complete {
            let data = build_codec_initialization_data(&identification, &self.packets);
            match data {
                Err(error) => {
                    if error.category() != DecoderErrorCategory::Corrupted {
                        return Err(error);
                    }
                    self.stream.identification = None;
                }
                Ok(data) => {
                    self.stream.codec_initialization_data = data;
                }
            }
            self.packets.clear();
            self.assembler.reset();
        }
        Ok(())
    }
}

fn index_of_stream_of_type<'a>(
    identifications: impl Iterator<Item = &'a Option<StreamIdentification>>,
    r#type: TrackType,
    index_within_type: usize,
) -> Option<usize> {
    let mut index: usize = 0;
    for (i, identification) in identifications.enumerate() {
        let Some(identification) = identification else {
            continue;
        };
        if identification.r#type != r#type {
            continue;
        }
        let current_index = index;
        index = index.wrapping_add(1);
        if current_index == index_within_type {
            return Some(i);
        }
    }
    None
}

// A chained file contains successive links, each containing concurrent logical streams.
#[derive(Debug, Default)]
struct Link {
    position: usize,
    streams: Vec<LinkStream>,
}

impl Link {
    fn clone(&self) -> DecoderErrorOr<Link> {
        let mut link = Link {
            position: self.position,
            ..Default::default()
        };
        for stream in &self.streams {
            let codec_initialization_data = copy_bytes(&stream.codec_initialization_data)?;
            decoder_try_alloc!(link.streams.try_reserve(1));
            link.streams.push(LinkStream {
                serial_number: stream.serial_number,
                identification: stream.identification,
                beginning_page: stream.beginning_page,
                codec_initialization_data,
            });
        }
        Ok(link)
    }

    fn index_of_serial_number(&self, serial_number: u32) -> Option<usize> {
        self.streams
            .iter()
            .position(|stream| stream.serial_number == serial_number)
    }

    fn index_of_stream_for_track(&self, r#type: TrackType, index_within_type: usize) -> Option<usize> {
        index_of_stream_of_type(
            self.streams.iter().map(|stream| &stream.identification),
            r#type,
            index_within_type,
        )
    }
}

#[derive(Clone, Debug)]
struct TrackDescription {
    track: Track,
    index_within_type: usize,
}

#[derive(Clone, Debug, Default)]
struct ScannedLink {
    position: usize,
    streams: Vec<StreamDescription>,
    preceding_stream_serial_number: Option<u32>,
    end_time: Option<Duration>,
    start_offset: Option<Duration>,
}

impl ScannedLink {
    fn index_of_stream_for_track(&self, r#type: TrackType, index_within_type: usize) -> Option<usize> {
        index_of_stream_of_type(
            self.streams.iter().map(|stream| &stream.identification),
            r#type,
            index_within_type,
        )
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct PageAnchor {
    serial_number: u32,
    position: usize,
    end_units: i64,
}

#[derive(Default)]
struct PublishedScan {
    links: Vec<ScannedLink>,
    anchors: Vec<PageAnchor>,
}

#[derive(Clone, Copy, Debug)]
struct SerialExtent {
    first_page: PageHeader,
    last_page: PageHeader,
}

struct ScannedByteRange {
    byte_range: CachedByteRange,

    next_page_position: Option<usize>,
    needs_resync: bool,
    previous_page: Option<PageHeader>,
    extents: Vec<SerialExtent>,
}

impl CachedRange for ScannedByteRange {
    fn new(start: usize, end: usize) -> Self {
        Self {
            byte_range: CachedByteRange::new(start, end),
            next_page_position: None,
            needs_resync: true,
            previous_page: None,
            extents: Vec::new(),
        }
    }

    fn byte_range(&self) -> &CachedByteRange {
        &self.byte_range
    }

    fn byte_range_mut(&mut self) -> &mut CachedByteRange {
        &mut self.byte_range
    }
}

#[derive(Default)]
struct ScannedStream {
    description: StreamDescription,
    beginning_page_position: usize,
    preceding_page: Option<PageHeader>,
    maximum_granule_position: Option<i64>,
    pending_headers: Option<StreamHeaderReader>,
    next_header_page_position: usize,
    packet_duration_parser: AudioPacketDurationParser,
}

struct BufferedScanner {
    walker: PageIterator,
    scanned_ranges: CachedByteRanges<ScannedByteRange>,
    streams: HashMap<u32, ScannedStream>,
    published: Arc<Mutex<PublishedScan>>,
}

struct TrackStatus {
    pages: PageIterator,
    assembler: PacketAssembler,
    link: Link,
    stream_index: Option<usize>,
    link_start_offset: Duration,
    link_end_time: Duration,
    packet_duration_parser: AudioPacketDurationParser,
    running_end_units: Option<i64>,
    needs_codec_configuration: bool,
    waiting_for_keyframe: bool,
    reading_seek_preroll_page: bool,
    ready_frames: VecDeque<CodedFrame>,
}

impl TrackStatus {
    fn new(pages: PageIterator) -> Self {
        Self {
            pages,
            assembler: PacketAssembler::default(),
            link: Link::default(),
            stream_index: None,
            link_start_offset: Duration::zero(),
            link_end_time: Duration::zero(),
            packet_duration_parser: AudioPacketDurationParser::default(),
            running_end_units: None,
            needs_codec_configuration: true,
            waiting_for_keyframe: false,
            reading_seek_preroll_page: false,
            ready_frames: VecDeque::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct LandingPage {
    position: usize,
    granule_position: Option<i64>,
}

pub struct OggDemuxer {
    stream: Arc<dyn MediaStream>,
    first_link: Arc<Link>,
    tracks: Vec<TrackDescription>,
    duration: Duration,
    tail_anchor: Option<PageAnchor>,
    published_scan: Arc<Mutex<PublishedScan>>,
    buffered_scan_thread: Arc<DemuxerScanThread>,
    track_statuses: Mutex<Vec<bool>>,
}

fn read_link<Cursor: BorrowMut<dyn MediaStreamCursor>>(pages: &mut PageIterator<Cursor>) -> DecoderErrorOr<Link> {
    let mut link = Link::default();
    let mut header_readers: Vec<StreamHeaderReader> = Vec::new();
    let mut reading_stream_starts = true;
    let needs_more_headers =
        |header_readers: &Vec<StreamHeaderReader>| header_readers.iter().any(StreamHeaderReader::needs_more_pages);
    while reading_stream_starts || needs_more_headers(&header_readers) {
        if !header_readers.is_empty() && pages.position().wrapping_sub(link.position) >= MAXIMUM_LINK_HEADER_BYTE_COUNT
        {
            break;
        }
        let page_or_error = pages.read_next_page();
        let page = match page_or_error {
            Err(error) => {
                if error.category() == DecoderErrorCategory::EndOfStream && !header_readers.is_empty() {
                    break;
                }
                return Err(error);
            }
            Ok(page) => page,
        };
        if page.header.begins_stream() {
            if !reading_stream_starts {
                pages.set_position(page.header.position);
                break;
            }
            if header_readers.is_empty() {
                link.position = page.header.position;
            }
            if header_readers.len() == MAXIMUM_LINK_STREAM_COUNT
                || header_readers
                    .iter()
                    .any(|reader| reader.stream.serial_number == page.header.serial_number)
            {
                return Err(DecoderError::corrupted("Ogg link announces too many streams"));
            }
            let mut reader = StreamHeaderReader::default();
            reader.consume(&page)?;
            header_readers.push(reader);
        } else {
            reading_stream_starts = false;
            for reader in &mut header_readers {
                if reader.stream.serial_number == page.header.serial_number && reader.needs_more_pages() {
                    reader.consume(&page)?;
                }
            }
        }
    }
    if header_readers.is_empty() {
        return Err(DecoderError::corrupted("No Ogg stream begins here"));
    }
    for mut reader in header_readers {
        if !reader.complete {
            reader.stream.identification = None;
        }
        link.streams.push(reader.stream);
    }
    Ok(link)
}

#[derive(Clone, Copy, Debug, Default)]
struct TailProbe {
    duration: Duration,
    serial_number: Option<u32>,
    position: usize,
    end_units: i64,
}

// The duration is where the last page of the file ends. A page of a stream the first link never announced means the
// file is chained, whose duration can only be learned by reading every link.
fn probe_tail(cursor: SharedCursor<'_>, link: &Link, stream_size: usize) -> DecoderErrorOr<TailProbe> {
    // The last page ends the file, so it starts within a page's reach of the end. Each window is read in one go, so
    // that a backward search through it asks for its data once.
    let mut bound = stream_size;
    let mut window_end = stream_size;
    let mut window: usize = 0;
    while window < MAXIMUM_TAIL_PROBE_WINDOW_COUNT && window_end > link.position {
        let window_start = link.position.max(if window_end > MAXIMUM_PAGE_SIZE {
            window_end.wrapping_sub(MAXIMUM_PAGE_SIZE)
        } else {
            0
        });
        let mut window_data = Vec::new();
        let window_size = window_end.wrapping_sub(window_start);
        decoder_try_alloc!(window_data.try_reserve_exact(window_size));
        window_data.resize(window_size, 0);
        cursor.seek_to_position(window_start)?;
        if let Err(error) = cursor.read_into(&mut window_data)
            && error.category() != DecoderErrorCategory::EndOfStream
        {
            return Err(error);
        }

        let mut tail = PageIterator::new(&mut *cursor, window_start);
        loop {
            let header = tail.find_last_page_before(bound, window_start)?;
            let Some(header) = header else {
                break;
            };
            let index = link.index_of_serial_number(header.serial_number);
            let Some(index) = index else {
                return Ok(TailProbe::default());
            };
            let identification = &link.streams[index].identification;
            if let Some(identification) = identification
                && header.has_granule_position()
            {
                let end_units = identification.end_units_of_granule_position(header.granule_position);
                return Ok(TailProbe {
                    duration: identification.time_of_units(end_units),
                    serial_number: Some(header.serial_number),
                    position: header.position,
                    end_units,
                });
            }
            bound = header.position;
        }
        window_end = window_start;
        window = window.wrapping_add(1);
    }
    Ok(TailProbe::default())
}

impl OggDemuxer {
    pub fn supports_container_mime_type(mime_type: ContainerMimeType) -> bool {
        mime_type.container_id == ContainerID::Ogg
    }

    pub fn supports_codec_in_container(container_id: ContainerID, codec_id: CodecID) -> bool {
        container_id == ContainerID::Ogg
            && matches!(
                codec_id,
                CodecID::Vorbis | CodecID::Opus | CodecID::FLAC | CodecID::Theora
            )
    }

    pub fn from_stream(stream: &Arc<dyn MediaStream>) -> DecoderErrorOr<Arc<dyn Demuxer>> {
        let mut cursor = stream.create_cursor();
        let mut pages = PageIterator::new(&mut *cursor, 0);
        let first_page = pages.read_page_at(0)?;
        if first_page.is_none_or(|first_page| !first_page.header.begins_stream()) {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::UnrecognizedFormat,
                "Stream is not Ogg",
            ));
        }

        let link = read_link(&mut pages)?;

        let mut tracks: Vec<TrackDescription> = Vec::new();
        for link_stream in &link.streams {
            let Some(identification) = &link_stream.identification else {
                continue;
            };
            let r#type = identification.r#type;
            let mut index_within_type: usize = 0;
            for track in &tracks {
                if track.track.r#type() == r#type {
                    index_within_type = index_within_type.wrapping_add(1);
                }
            }
            tracks.push(TrackDescription {
                track: identification.create_track(tracks.len()),
                index_within_type,
            });
        }
        if tracks.is_empty() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NotImplemented,
                "Ogg stream has no logical stream we can read",
            ));
        }

        let mut tail = TailProbe::default();
        if let Some(stream_size) = stream.expected_size() {
            tail = probe_tail(&mut *cursor, &link, stream_size as usize)?;
        }
        let mut tail_anchor: Option<PageAnchor> = None;
        if let Some(serial_number) = tail.serial_number {
            tail_anchor = Some(PageAnchor {
                serial_number,
                position: tail.position,
                end_units: tail.end_units,
            });
        }

        Ok(Arc::new(OggDemuxer::new(
            stream,
            link,
            tracks,
            tail.duration,
            tail_anchor,
        )))
    }

    fn new(
        stream: &Arc<dyn MediaStream>,
        first_link: Link,
        tracks: Vec<TrackDescription>,
        duration: Duration,
        tail_anchor: Option<PageAnchor>,
    ) -> Self {
        let published_scan = Arc::new(Mutex::new(PublishedScan::default()));
        let buffered_scan_thread = start_buffered_scan_thread(stream, &first_link, &tracks, duration, &published_scan);
        let track_count = tracks.len();
        Self {
            stream: stream.clone(),
            first_link: Arc::new(first_link),
            tracks,
            duration,
            tail_anchor,
            published_scan,
            buffered_scan_thread,
            track_statuses: Mutex::new(vec![false; track_count]),
        }
    }

    fn track_description(&self, track: &Track) -> &TrackDescription {
        assert!(track.identifier() < self.tracks.len());
        let description = &self.tracks[track.identifier()];
        assert!(description.track == *track);
        description
    }
}

impl Drop for OggDemuxer {
    fn drop(&mut self) {
        self.buffered_scan_thread.shutdown();
    }
}

fn packet_duration_in_units(
    packet_duration_parser: &mut AudioPacketDurationParser,
    identification: &StreamIdentification,
    packet: &[u8],
) -> i64 {
    if identification.codec_id == CodecID::Theora {
        return 1;
    }
    let duration = packet_duration_parser.parse_duration_in_samples_of_packet(packet);
    match duration {
        Err(_) => 0,
        Ok(duration) => i64::from(duration),
    }
}

impl BufferedScanner {
    fn start_units_of_page(
        walker: &mut PageIterator,
        header: &PageHeader,
        stream: &ScannedStream,
        end_units: i64,
    ) -> i64 {
        let identification = stream.description.identification.unwrap();
        // Without the codec's headers, only the end of the page is known to be decodable.
        if identification.codec_id != CodecID::Theora && !stream.packet_duration_parser.parses_durations() {
            return end_units;
        }
        let mut packet_duration_parser = stream.packet_duration_parser;
        packet_duration_parser.reset();

        let page = walker.read_page_at(header.position);
        let Ok(Some(page)) = page else {
            return end_units;
        };

        let mut duration_units: i64 = 0;
        for fragment in page.packet_fragments() {
            if fragment.starts_packet && fragment.ends_packet && !is_header_packet(&identification, fragment.bytes) {
                duration_units = duration_units.wrapping_add(packet_duration_in_units(
                    &mut packet_duration_parser,
                    &identification,
                    fragment.bytes,
                ));
            }
        }
        end_units.wrapping_sub(duration_units)
    }

    fn scan_page(&mut self, range: &mut ScannedByteRange, header: &PageHeader) {
        if header.begins_stream() {
            if !self.streams.contains_key(&header.serial_number) {
                if self.streams.len() >= MAXIMUM_SCANNED_STREAM_COUNT {
                    return;
                }
                let scanned_stream = ScannedStream {
                    description: StreamDescription {
                        serial_number: header.serial_number,
                        identification: None,
                    },
                    beginning_page_position: header.position,
                    pending_headers: Some(StreamHeaderReader::default()),
                    next_header_page_position: header.position,
                    ..Default::default()
                };
                self.streams.insert(header.serial_number, scanned_stream);
            }
            let stream = self.streams.get_mut(&header.serial_number).unwrap();
            if stream.beginning_page_position == header.position && range.previous_page.is_some() {
                stream.preceding_page = range.previous_page;
            }
            return;
        }
        if !header.has_granule_position() {
            return;
        }
        for extent in &mut range.extents {
            if extent.first_page.serial_number == header.serial_number {
                extent.last_page = *header;
                return;
            }
        }
        if range.extents.len() < MAXIMUM_SCANNED_STREAM_COUNT {
            range.extents.push(SerialExtent {
                first_page: *header,
                last_page: *header,
            });
        }
    }

    fn walk(&mut self, range: &mut ScannedByteRange) {
        if range.next_page_position.is_none() {
            range.next_page_position = Some(range.byte_range.byte_start);
            range.needs_resync = true;
            range.previous_page = None;
        }
        while range.next_page_position.unwrap() < range.byte_range.byte_end {
            let next_page_position = range.next_page_position.unwrap();
            self.walker.set_position(next_page_position);
            if range.needs_resync {
                let bound = range
                    .byte_range
                    .byte_end
                    .min(next_page_position.wrapping_add(MAXIMUM_RESYNC_BYTES_PER_SCAN));
                let found = self.walker.resync_forward(bound);
                let Ok(found) = found else {
                    return;
                };
                if !found {
                    // Retain enough overlap to retry a page cut off by the buffered range.
                    if bound == next_page_position.wrapping_add(MAXIMUM_RESYNC_BYTES_PER_SCAN) {
                        range.next_page_position = Some(bound.wrapping_sub(MAXIMUM_PAGE_SIZE));
                    }
                    return;
                }
                range.next_page_position = Some(self.walker.position());
                range.needs_resync = false;
                range.previous_page = None;
            }

            let result = self.walker.read_next_page_header();
            let Ok(result) = result else {
                return;
            };
            let header = match result {
                PageHeaderReadResult::PageReadFailure(failure) => {
                    if failure == PageReadFailure::Incomplete {
                        return;
                    }
                    range.next_page_position = Some(range.next_page_position.unwrap().wrapping_add(1));
                    range.needs_resync = true;
                    continue;
                }
                PageHeaderReadResult::PageHeader(header) => header,
            };
            if header.end_position() > range.byte_range.byte_end {
                return;
            }
            self.scan_page(range, &header);
            range.previous_page = Some(header);
            range.next_page_position = Some(header.end_position());
        }
    }

    fn read_pending_headers(walker: &mut PageIterator, stream: &mut ScannedStream) {
        let Some(reader) = &mut stream.pending_headers else {
            return;
        };
        let mut pages = walker.copy();
        pages.set_position(stream.next_header_page_position);
        while pages.position().wrapping_sub(stream.beginning_page_position) < MAXIMUM_LINK_HEADER_BYTE_COUNT {
            let result = pages.read_next_page_header();
            let Ok(result) = result else {
                return;
            };
            let header = match result {
                PageHeaderReadResult::PageReadFailure(failure) => {
                    if failure == PageReadFailure::Incomplete {
                        return;
                    }
                    break;
                }
                PageHeaderReadResult::PageHeader(header) => header,
            };
            if header.begins_stream()
                && header.position != stream.beginning_page_position
                && reader.stream.serial_number == header.serial_number
            {
                break;
            }
            if header.serial_number == stream.description.serial_number {
                let page = pages.read_page_at(header.position);
                let Ok(Some(page)) = page else {
                    return;
                };
                if reader.consume(&page).is_err() {
                    break;
                }
                if !reader.needs_more_pages() {
                    stream.description.identification = reader.stream.identification;
                    if let Some(identification) = &stream.description.identification {
                        stream.packet_duration_parser = AudioPacketDurationParser::create(
                            identification.codec_id,
                            &reader.stream.codec_initialization_data,
                        )
                        .unwrap_or_default();
                    }
                    break;
                }
            }
            stream.next_header_page_position = pages.position();
        }
        stream.pending_headers = None;
    }

    fn assemble_links(&self, first_link_position: usize) -> Vec<ScannedLink> {
        let mut ordered_streams: Vec<&ScannedStream> = self.streams.values().collect();
        ordered_streams.sort_unstable_by_key(|stream| stream.beginning_page_position);

        let mut links: Vec<ScannedLink> = Vec::new();
        let mut link_indices: HashMap<u32, usize> = HashMap::new();
        for stream in ordered_streams {
            let mut concurrent_link_index: Option<usize> = None;
            if let Some(preceding_page) = &stream.preceding_page
                && preceding_page.begins_stream()
            {
                concurrent_link_index = link_indices.get(&preceding_page.serial_number).copied();
            }
            if concurrent_link_index.is_none_or(|concurrent_link_index| {
                links[concurrent_link_index].streams.len() >= MAXIMUM_LINK_STREAM_COUNT
            }) {
                let mut link = ScannedLink {
                    position: stream.beginning_page_position,
                    ..Default::default()
                };
                if let Some(preceding_page) = &stream.preceding_page
                    && !preceding_page.begins_stream()
                {
                    link.preceding_stream_serial_number = Some(preceding_page.serial_number);
                }
                links.push(link);
                concurrent_link_index = Some(links.len().wrapping_sub(1));
            }
            let concurrent_link_index = concurrent_link_index.unwrap();
            let link = &mut links[concurrent_link_index];
            link.streams.push(stream.description.clone());
            link_indices.insert(stream.description.serial_number, concurrent_link_index);
            if let Some(identification) = &stream.description.identification
                && let Some(maximum_granule_position) = stream.maximum_granule_position
            {
                let end_time = identification
                    .time_of_units(identification.end_units_of_granule_position(maximum_granule_position));
                link.end_time = Some(link.end_time.unwrap_or(Duration::zero()).max(end_time));
            }
        }
        for i in 0..links.len() {
            if links[i].position == first_link_position {
                links[i].start_offset = Some(Duration::zero());
                continue;
            }
            let Some(preceding_stream_serial_number) = links[i].preceding_stream_serial_number else {
                continue;
            };
            let preceding_index = link_indices.get(&preceding_stream_serial_number).copied();
            let Some(preceding_index) = preceding_index.filter(|preceding_index| *preceding_index < i) else {
                continue;
            };
            let preceding = &links[preceding_index];
            if let (Some(preceding_start_offset), Some(preceding_end_time)) =
                (preceding.start_offset, preceding.end_time)
            {
                links[i].start_offset = Some(preceding_start_offset + preceding_end_time);
            }
        }
        links
    }

    fn scan_available_ranges(
        &mut self,
        availability: &Availability,
        tracks: &[TrackDescription],
        first_link_position: usize,
        minimum_duration: Duration,
    ) -> DemuxerScanState {
        let mut scanned_ranges = std::mem::take(&mut self.scanned_ranges);
        scanned_ranges.update(&availability.byte_ranges, |range, change| {
            if cached_byte_ranges::has_flag(change, CachedRangeChange::Start)
                || range.next_page_position.unwrap_or(range.byte_range.byte_start) > range.byte_range.byte_end
            {
                range.next_page_position = None;
                range.extents.clear();
            }
            self.walk(range);
        });
        self.scanned_ranges = scanned_ranges;
        for stream in self.streams.values_mut() {
            Self::read_pending_headers(&mut self.walker, stream);
        }
        for range in self.scanned_ranges.ranges() {
            for extent in &range.extents {
                if let Some(stream) = self.streams.get_mut(&extent.last_page.serial_number) {
                    stream.maximum_granule_position = Some(
                        stream
                            .maximum_granule_position
                            .unwrap_or(0)
                            .max(extent.last_page.granule_position),
                    );
                }
            }
        }
        let links = self.assemble_links(first_link_position);
        let mut link_indices: HashMap<u32, usize> = HashMap::new();
        for (i, link) in links.iter().enumerate() {
            for stream in &link.streams {
                link_indices.insert(stream.serial_number, i);
            }
        }

        let mut scans: Vec<BufferedRangesScan> = Vec::new();
        for track in tracks {
            scans.push(BufferedRangesScan {
                time_ranges: TimeRanges::new(),
                last_byte_range_has_samples: false,
                track_identifier: track.track.identifier() as u64,
            });
        }
        let mut anchors: Vec<PageAnchor> = Vec::new();
        for range in self.scanned_ranges.ranges() {
            let mut starts: Vec<Option<Duration>> = vec![None; tracks.len()];
            let mut ends: Vec<Option<Duration>> = vec![None; tracks.len()];
            for extent in &range.extents {
                let serial_number = extent.first_page.serial_number;
                let stream_entry = self.streams.get(&serial_number);
                let Some(stream) = stream_entry else {
                    continue;
                };
                let Some(identification) = &stream.description.identification else {
                    continue;
                };
                let link = &links[*link_indices.get(&serial_number).unwrap()];
                let first_end_units = identification.end_units_of_granule_position(extent.first_page.granule_position);
                let last_end_units = identification.end_units_of_granule_position(extent.last_page.granule_position);
                anchors.push(PageAnchor {
                    serial_number,
                    position: extent.first_page.position,
                    end_units: first_end_units,
                });
                anchors.push(PageAnchor {
                    serial_number,
                    position: extent.last_page.position,
                    end_units: last_end_units,
                });
                let Some(link_start_offset) = link.start_offset else {
                    continue;
                };
                let first_start_units =
                    Self::start_units_of_page(&mut self.walker, &extent.first_page, stream, first_end_units);
                for (track_index, track) in tracks.iter().enumerate() {
                    let stream_index = link.index_of_stream_for_track(track.track.r#type(), track.index_within_type);
                    let Some(stream_index) = stream_index else {
                        continue;
                    };
                    if link.streams[stream_index].serial_number != serial_number {
                        continue;
                    }
                    let start =
                        link_start_offset + identification.time_of_units(first_start_units).max(Duration::zero());
                    let end = link_start_offset + identification.time_of_units(last_end_units);
                    if starts[track_index].is_none_or(|existing_start| start < existing_start) {
                        starts[track_index] = Some(start);
                    }
                    if ends[track_index].is_none_or(|existing_end| end > existing_end) {
                        ends[track_index] = Some(end);
                    }
                }
            }
            for track_index in 0..tracks.len() {
                let scan = &mut scans[track_index];
                let has_samples = match starts[track_index] {
                    Some(start) => start < ends[track_index].unwrap(),
                    None => false,
                };
                scan.last_byte_range_has_samples = has_samples;
                if has_samples {
                    scan.time_ranges.add_range(
                        starts[track_index].unwrap(),
                        ends[track_index].unwrap(),
                        Duration::zero(),
                    );
                }
            }
        }

        {
            let mut published = self.published.lock().unwrap();
            published.links = links;
            published.anchors = anchors;
        }
        DemuxerScanState::create_from_track_scans(scans, minimum_duration, availability.closing_bytes_are_available())
    }
}

fn start_buffered_scan_thread(
    stream: &Arc<dyn MediaStream>,
    first_link: &Link,
    tracks: &[TrackDescription],
    duration: Duration,
    published_scan: &Arc<Mutex<PublishedScan>>,
) -> Arc<DemuxerScanThread> {
    let mut streams: HashMap<u32, ScannedStream> = HashMap::new();
    let mut preceding_page: Option<PageHeader> = None;
    for stream in &first_link.streams {
        let mut scanned_stream = ScannedStream {
            description: StreamDescription {
                serial_number: stream.serial_number,
                identification: stream.identification,
            },
            beginning_page_position: stream.beginning_page.position,
            preceding_page,
            ..Default::default()
        };
        if let Some(identification) = &stream.identification {
            scanned_stream.packet_duration_parser =
                AudioPacketDurationParser::create(identification.codec_id, &stream.codec_initialization_data)
                    .unwrap_or_default();
        }
        streams.insert(stream.serial_number, scanned_stream);
        preceding_page = Some(stream.beginning_page);
    }

    let mut scan_cursor = stream.create_cursor();
    scan_cursor.set_is_blocking(false);
    let mut scanner = BufferedScanner {
        walker: PageIterator::new(scan_cursor, 0),
        scanned_ranges: CachedByteRanges::new(),
        streams,
        published: published_scan.clone(),
    };
    published_scan.lock().unwrap().links = scanner.assemble_links(first_link.position);

    let initial_state = DemuxerScanState {
        duration,
        ..Default::default()
    };
    let tracks = tracks.to_vec();
    let first_link_position = first_link.position;
    DemuxerScanThread::start(
        stream.clone(),
        initial_state,
        Box::new(move |availability: &Availability| {
            scanner.scan_available_ranges(availability, &tracks, first_link_position, duration)
        }),
    )
}

fn enter_link(
    status: &mut TrackStatus,
    description: &TrackDescription,
    link: Link,
    start_offset: Duration,
) -> DecoderErrorOr<()> {
    let mut packet_duration_parser = AudioPacketDurationParser::default();
    let stream_index = link.index_of_stream_for_track(description.track.r#type(), description.index_within_type);
    if let Some(stream_index) = stream_index {
        let stream = &link.streams[stream_index];
        packet_duration_parser = AudioPacketDurationParser::create(
            stream.identification.unwrap().codec_id,
            &stream.codec_initialization_data,
        )?;
    }

    status.link = link;
    status.stream_index = stream_index;
    status.link_start_offset = start_offset;
    status.link_end_time = Duration::zero();
    status.packet_duration_parser = packet_duration_parser;
    status.assembler.reset();
    status.running_end_units = None;
    status.needs_codec_configuration = true;
    status.reading_seek_preroll_page = false;
    status.ready_frames.clear();
    Ok(())
}

fn queue_packets(status: &mut TrackStatus, header: &PageHeader, mut packets: Vec<Box<[u8]>>) {
    let stream = &status.link.streams[status.stream_index.unwrap()];
    let identification = stream.identification.unwrap();

    packets.retain(|packet| !is_header_packet(&identification, packet));

    let mut durations: Vec<i64> = Vec::new();
    for packet in &packets {
        durations.push(packet_duration_in_units(
            &mut status.packet_duration_parser,
            &identification,
            packet,
        ));
    }

    // A page's granule position is where its last packet ends, which places every packet that completes on it.
    // The final page of a stream may end before its last packet does, trimming that packet's end, so it is placed
    // from the packets before it where they are known.
    let mut ends: Vec<i64> = vec![0; packets.len()];
    let mut trailing_trim_units: i64 = 0;
    let place_packet_ends_from_start_units = |ends: &mut Vec<i64>, mut start: i64| {
        for i in 0..packets.len() {
            start = start.wrapping_add(durations[i]);
            ends[i] = start;
        }
    };
    if header.has_granule_position() {
        let page_end = identification.end_units_of_granule_position(header.granule_position);
        if header.ends_stream()
            && let Some(running_end_units) = status.running_end_units
            && !packets.is_empty()
        {
            place_packet_ends_from_start_units(&mut ends, running_end_units);
            if *ends.last().unwrap() > page_end {
                trailing_trim_units = ends
                    .last()
                    .unwrap()
                    .wrapping_sub(page_end)
                    .min(*durations.last().unwrap());
            }
        } else {
            let mut end = page_end;
            for i in (0..packets.len()).rev() {
                ends[i] = end;
                end = end.wrapping_sub(durations[i]);
            }
        }
        status.running_end_units = Some(page_end);
    } else if let Some(running_end_units) = status.running_end_units {
        place_packet_ends_from_start_units(&mut ends, running_end_units);
        if !packets.is_empty() {
            status.running_end_units = Some(*ends.last().unwrap());
        }
    } else {
        return;
    }
    if status.reading_seek_preroll_page {
        status.reading_seek_preroll_page = false;
        return;
    }

    let packet_count = packets.len();
    for (i, packet) in packets.into_iter().enumerate() {
        let mut flags = FrameFlags::Keyframe;
        if identification.codec_id == CodecID::Theora {
            // An empty packet repeats the frame before it, which the sink holds anyway.
            if packet.is_empty() {
                continue;
            }
            if !is_theora_keyframe(&packet) {
                if status.waiting_for_keyframe {
                    continue;
                }
                flags = FrameFlags::None;
            }
            status.waiting_for_keyframe = false;
        }

        let start_time = identification.time_of_units(ends[i].wrapping_sub(durations[i]));
        let full_end_time = identification.time_of_units(ends[i]);
        let mut end_time = full_end_time;
        if i == packet_count.wrapping_sub(1) {
            end_time = identification.time_of_units(ends[i].wrapping_sub(trailing_trim_units));
        }

        // Audio before the start of the stream is decoded but not played. Opus decoders drop the pre-skip themselves,
        // as they do for Matroska, so for Opus it is only left out of the frame's time.
        let mut presentation_time = start_time;
        let mut leading_discard = Duration::zero();
        if identification.r#type == TrackType::Audio && start_time < Duration::zero() {
            presentation_time = end_time.min(Duration::zero());
            if identification.codec_id != CodecID::Opus {
                leading_discard = presentation_time - start_time;
            }
        }

        let mut frame = CodedFrame::new(
            identification.codec_id,
            status.link_start_offset + presentation_time,
            status.link_start_offset + presentation_time,
            end_time - presentation_time,
            flags,
            packet,
            None,
        );
        frame.set_leading_discard(leading_discard);
        frame.set_trailing_discard(full_end_time - end_time);
        status.ready_frames.push_back(frame);
    }
}

fn handle_page(status: &mut TrackStatus, description: &TrackDescription, page: Page) -> DecoderErrorOr<()> {
    let header = page.header;
    let stream_index = status.link.index_of_serial_number(header.serial_number);
    let Some(stream_index) = stream_index else {
        if !header.begins_stream() {
            return Ok(());
        }
        // Keep header reads separate from playback so an interrupted link transition can be retried.
        let link = {
            let mut link_reader = status.pages.copy();
            link_reader.set_position(header.position);
            read_link(&mut link_reader)
        };
        let link = match link {
            Err(error) => {
                status.pages.set_position(header.position);
                return Err(error);
            }
            Ok(link) => link,
        };
        let start_offset = status.link_start_offset + status.link_end_time;
        enter_link(status, description, link, start_offset)?;
        status.pages.set_position(header.position);
        return Ok(());
    };

    let stream = &status.link.streams[stream_index];
    if let Some(identification) = &stream.identification
        && header.has_granule_position()
    {
        let end_time =
            identification.time_of_units(identification.end_units_of_granule_position(header.granule_position));
        status.link_end_time = status.link_end_time.max(end_time);
    }
    if Some(stream_index) != status.stream_index {
        return Ok(());
    }

    let packets = status.assembler.take_completed_packets(&page);
    let packets = match packets {
        Err(error) => {
            if error.category() == DecoderErrorCategory::Corrupted {
                return Ok(());
            }
            return Err(error);
        }
        Ok(packets) => packets,
    };
    queue_packets(status, &header, packets);
    Ok(())
}

#[derive(Clone, Copy, Debug)]
struct TimedPage {
    position: usize,
    end_units: i64,
}

fn read_timed_page_at_or_after(
    iterator: &mut PageIterator,
    position: usize,
    bound: usize,
    serial_number: u32,
    identification: &StreamIdentification,
) -> DecoderErrorOr<Option<TimedPage>> {
    let mut probe = iterator.copy();
    probe.set_position(position);
    if !probe.resync_forward(bound)? {
        return Ok(None);
    }
    while probe.position() < bound {
        let result = probe.read_next_page_header()?;
        let PageHeaderReadResult::PageHeader(header) = result else {
            break;
        };
        if header.serial_number == serial_number && header.has_granule_position() {
            return Ok(Some(TimedPage {
                position: header.position,
                end_units: identification.end_units_of_granule_position(header.granule_position),
            }));
        }
    }
    Ok(None)
}

#[derive(Clone, Copy, Debug)]
struct Anchor {
    byte: usize,
    units: i64,
}

#[allow(clippy::too_many_arguments)]
fn find_landing_page(
    iterator: &mut PageIterator,
    link_position: usize,
    link_end_position: Option<usize>,
    serial_number: u32,
    identification: &StreamIdentification,
    target_units: i64,
    anchors: &[PageAnchor],
    tail_anchor: Option<PageAnchor>,
) -> DecoderErrorOr<LandingPage> {
    if target_units <= 0 {
        return Ok(LandingPage {
            position: link_position,
            granule_position: None,
        });
    }

    let mut low = Anchor {
        byte: link_position,
        units: 0,
    };
    let mut high: Option<Anchor> = None;
    {
        let mut consider = |anchor: &PageAnchor| {
            if anchor.serial_number != serial_number || anchor.position < link_position {
                return;
            }
            if let Some(link_end_position) = link_end_position
                && anchor.position >= link_end_position
            {
                return;
            }
            if anchor.end_units <= target_units {
                if anchor.end_units >= low.units {
                    low = Anchor {
                        byte: anchor.position,
                        units: anchor.end_units,
                    };
                }
            } else if high.is_none_or(|high| anchor.end_units < high.units) {
                high = Some(Anchor {
                    byte: anchor.position,
                    units: anchor.end_units,
                });
            }
        };
        for anchor in anchors {
            consider(anchor);
        }
        if let Some(tail_anchor) = &tail_anchor {
            consider(tail_anchor);
        }
    }
    if high.is_some_and(|high| high.byte <= low.byte) {
        high = None;
    }

    // Aim before the target, so that a probe lands before it rather than closing in from one side, and then walk.
    let mut underestimate_target_by = identification.units_of_time(SEEK_LEAD).max(1);
    for _ in 0..MAXIMUM_SEEK_PROBE_COUNT {
        if target_units.wrapping_sub(low.units) <= underestimate_target_by {
            break;
        }
        let Some(current_high) = high else {
            break;
        };
        if current_high.byte <= low.byte.wrapping_add(1) || current_high.units <= low.units {
            break;
        }
        let aim = target_units.wrapping_sub(underestimate_target_by);
        let units_fraction = aim.wrapping_sub(low.units) as f64 / current_high.units.wrapping_sub(low.units) as f64;
        let mut guess = low
            .byte
            .wrapping_add((current_high.byte.wrapping_sub(low.byte) as f64 * units_fraction) as usize);
        guess = guess.clamp(low.byte.wrapping_add(1), current_high.byte.wrapping_sub(1));

        let page = read_timed_page_at_or_after(iterator, guess, current_high.byte, serial_number, identification)?;
        let Some(page) = page else {
            // None of the stream's pages lie past the guess, so the one we know of is the closest.
            high = Some(Anchor {
                byte: guess,
                units: current_high.units,
            });
            continue;
        };
        if page.end_units <= target_units {
            low = Anchor {
                byte: page.position,
                units: page.end_units,
            };
        } else {
            high = Some(Anchor {
                byte: page.position,
                units: page.end_units,
            });
            underestimate_target_by = underestimate_target_by.wrapping_mul(2);
        }
    }

    // Walk to the last of the stream's pages that ends by the target. The packet it ends with starts no later than
    // that.
    let mut landing = LandingPage {
        position: low.byte,
        granule_position: None,
    };
    let mut walker = iterator.copy();
    walker.set_position(low.byte);
    let mut passed_stream_starts = false;
    loop {
        if let Some(link_end_position) = link_end_position
            && walker.position() >= link_end_position
        {
            break;
        }
        let result = walker.read_next_page_header()?;
        let header = match result {
            PageHeaderReadResult::PageReadFailure(failure) => {
                if failure == PageReadFailure::Incomplete {
                    break;
                }
                walker.set_position(walker.position().wrapping_add(1));
                if !walker.resync_forward(usize::MAX)? {
                    break;
                }
                continue;
            }
            PageHeaderReadResult::PageHeader(header) => header,
        };
        if header.begins_stream() {
            if passed_stream_starts {
                break;
            }
            continue;
        }
        passed_stream_starts = true;
        if header.serial_number != serial_number || !header.has_granule_position() {
            continue;
        }
        if identification.end_units_of_granule_position(header.granule_position) > target_units {
            break;
        }
        landing = LandingPage {
            position: header.position,
            granule_position: Some(header.granule_position),
        };
    }
    Ok(landing)
}

struct OggTrackReader {
    first_link: Arc<Link>,
    tail_anchor: Option<PageAnchor>,
    published_scan: Arc<Mutex<PublishedScan>>,
    description: TrackDescription,
    status: TrackStatus,
    control: Arc<CursorTrackControl>,
}

impl Demuxer for OggDemuxer {
    fn create_context_for_track(&self, track: &Track) -> DecoderErrorOr<Box<dyn DemuxerTrackReader>> {
        let description = self.track_description(track);
        let mut cursor = self.stream.create_cursor();
        cursor.set_is_blocking(true);
        let control = Arc::new(CursorTrackControl {
            cursor_control: cursor.control(),
        });

        let mut status = TrackStatus::new(PageIterator::new(cursor, self.first_link.position));
        enter_link(
            &mut status,
            description,
            Link::clone(&self.first_link)?,
            Duration::zero(),
        )?;

        {
            let mut track_statuses = self.track_statuses.lock().unwrap();
            assert!(!track_statuses[track.identifier()]);
            track_statuses[track.identifier()] = true;
        }
        Ok(Box::new(OggTrackReader {
            first_link: self.first_link.clone(),
            tail_anchor: self.tail_anchor,
            published_scan: self.published_scan.clone(),
            description: description.clone(),
            status,
            control,
        }))
    }

    fn get_tracks_for_type(&self, r#type: TrackType) -> DecoderErrorOr<Vec<Track>> {
        let mut tracks = Vec::new();
        for description in &self.tracks {
            if description.track.r#type() == r#type {
                tracks.push(description.track.clone());
            }
        }
        Ok(tracks)
    }

    fn get_preferred_track_for_type(&self, r#type: TrackType) -> DecoderErrorOr<Option<Track>> {
        for description in &self.tracks {
            if description.track.r#type() == r#type {
                return Ok(Some(description.track.clone()));
            }
        }
        Ok(None)
    }

    fn name(&self) -> String {
        "Ogg Demuxer".into()
    }

    fn select_fast_seek_target_for_track(&self, _track: &Track, target: Duration, _mode: SeekMode) -> Duration {
        target
    }

    fn total_duration(&self) -> DecoderErrorOr<Duration> {
        Ok(self.duration)
    }

    fn duration_of_track(&self, _track: &Track) -> DecoderErrorOr<Duration> {
        self.total_duration()
    }

    fn scan_state(&self) -> Arc<DemuxerScanState> {
        self.buffered_scan_thread.main_thread_state()
    }

    fn set_scan_state_change_handler(&self, event_loop: EventLoopHandle, handler: Option<ScanStateChangeHandler>) {
        self.buffered_scan_thread.set_change_handler(
            event_loop,
            Some(Box::new(move || {
                if let Some(handler) = &handler {
                    handler(&TimeRanges::new());
                }
            })),
        );
    }
}

impl DemuxerTrackReader for OggTrackReader {
    fn get_next_sample_for_track(&mut self) -> DecoderErrorOr<CodedFrame> {
        let description = &self.description;
        let status = &mut self.status;

        loop {
            if let Some(mut frame) = status.ready_frames.pop_front() {
                if status.needs_codec_configuration {
                    status.needs_codec_configuration = false;
                    let stream = &status.link.streams[status.stream_index.unwrap()];
                    frame.set_new_codec_configuration(copy_bytes(&stream.codec_initialization_data)?);
                }
                return Ok(frame);
            }
            if status.stream_index.is_none() {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::EndOfStream,
                    "The track has no stream in this link",
                ));
            }
            let page = status.pages.read_next_page()?;
            handle_page(status, description, page)?;
        }
    }

    fn seek_to_most_recent_keyframe(
        &mut self,
        timestamp: Duration,
        options: DemuxerSeekOptions,
    ) -> DecoderErrorOr<DemuxerSeekResult> {
        let description = &self.description;
        let status = &mut self.status;

        let links: Vec<ScannedLink>;
        let anchors: Vec<PageAnchor>;
        {
            let published_scan = self.published_scan.lock().unwrap();
            links = published_scan.links.clone();
            anchors = published_scan.anchors.clone();
        }

        let mut link_position = self.first_link.position;
        let mut start_offset = Duration::zero();
        let mut link_end_position: Option<usize> = None;
        for (i, link) in links.iter().enumerate() {
            let Some(link_start_offset) = link.start_offset else {
                continue;
            };
            if link_start_offset > timestamp {
                continue;
            }
            if link
                .index_of_stream_for_track(description.track.r#type(), description.index_within_type)
                .is_none()
            {
                continue;
            }
            link_position = link.position;
            start_offset = link_start_offset;
            link_end_position = None;
            if i.wrapping_add(1) < links.len() {
                link_end_position = Some(links[i.wrapping_add(1)].position);
            }
        }

        let link = if link_position == status.link.position {
            status.link.clone()?
        } else if link_position == self.first_link.position {
            Link::clone(&self.first_link)?
        } else {
            let mut link_reader = status.pages.copy();
            link_reader.set_position(link_position);
            read_link(&mut link_reader)?
        };
        let stream_index = link.index_of_stream_for_track(description.track.r#type(), description.index_within_type);
        let Some(stream_index) = stream_index else {
            return Err(DecoderError::corrupted(
                "The link we seek into does not carry the track",
            ));
        };
        let stream = &link.streams[stream_index];
        let identification = stream.identification.unwrap();
        let stream_serial_number = stream.serial_number;

        let mut local_target = timestamp - start_offset;
        if identification.codec_id == CodecID::Opus {
            local_target -= OPUS_SEEK_PREROLL;
        }
        let target_units = identification.units_of_time(local_target);
        let mut landing: LandingPage;
        if identification.codec_id == CodecID::Theora {
            // Land on a page ending by the target frame, then on the page before the keyframe that frame depends on.
            landing = find_landing_page(
                &mut status.pages,
                link.position,
                link_end_position,
                stream_serial_number,
                &identification,
                target_units.wrapping_add(1),
                &anchors,
                self.tail_anchor,
            )?;
            if let Some(granule_position) = landing.granule_position {
                let keyframe_units = identification.theora_keyframe_start_units(granule_position);
                landing = find_landing_page(
                    &mut status.pages,
                    link.position,
                    link_end_position,
                    stream_serial_number,
                    &identification,
                    keyframe_units,
                    &anchors,
                    self.tail_anchor,
                )?;
            }
        } else {
            landing = find_landing_page(
                &mut status.pages,
                link.position,
                link_end_position,
                stream_serial_number,
                &identification,
                target_units,
                &anchors,
                self.tail_anchor,
            )?;
        }

        if link.position != status.link.position {
            enter_link(status, description, link, start_offset)?;
        }
        status.pages.set_position(landing.position);
        status.assembler.reset();
        status.running_end_units = None;
        status.ready_frames.clear();
        status.packet_duration_parser.reset();
        status.waiting_for_keyframe = description.track.r#type() == TrackType::Video;
        status.reading_seek_preroll_page = landing.granule_position.is_some();
        if demuxer::has_flag(options, DemuxerSeekOptions::NeedCodecConfiguration) {
            status.needs_codec_configuration = true;
        }
        Ok(DemuxerSeekResult::MovedPosition)
    }

    fn control(&self) -> Arc<dyn DemuxerTrackControl> {
        self.control.clone()
    }
}

#[cfg(test)]
mod tests;
