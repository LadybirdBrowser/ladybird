/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the 2D canvases of a WebContent process recorded and have not drawn yet, and the order they draw it in.
//!
//! A canvas draws once something needs its pixels, and then draws all it has at once. Canvases only have to keep to the
//! order that WebContent recorded them in where one reads another: the canvas that is read first draws all it recorded
//! before the read, and none of what it recorded after it.

use libcompositing_rust::display_list::commands::CanvasId;
use std::collections::{BTreeSet, HashMap, VecDeque};

/// A place in the order that WebContent recorded the segments of all of its canvases in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct StreamPosition(u64);

/// Commands of one canvas, which other canvases see all or none of.
pub struct Segment<T> {
    pub commands: T,
    /// The other 2D canvases whose pixels the commands read.
    pub canvases_read: Vec<CanvasId>,
    /// The ID of each image frame that the commands hold on to, and the size of its pixels.
    pub image_frames: Vec<(u64, usize)>,
    /// Whether the canvas holds the same after the commands whatever it held before them.
    pub replaces_every_pixel: bool,
    pub size: usize,
}

struct RecordedSegment<T> {
    position: StreamPosition,
    segment: Segment<T>,
}

struct Recording<T> {
    segments: VecDeque<RecordedSegment<T>>,
    latest_segment_that_replaces_every_pixel: Option<StreamPosition>,
    size: usize,
}

impl<T> Default for Recording<T> {
    fn default() -> Self {
        Self {
            segments: VecDeque::new(),
            latest_segment_that_replaces_every_pixel: None,
            size: 0,
        }
    }
}

/// The image frames that the segments which are not drawn yet hold on to.
#[derive(Default)]
struct HeldImageFrames {
    held: HashMap<u64, HeldImageFrame>,
    size: usize,
}

struct HeldImageFrame {
    size: usize,
    segment_count: usize,
}

impl HeldImageFrames {
    fn hold(&mut self, id: u64, size: usize) {
        let image_frame = self.held.entry(id).or_insert_with(|| {
            self.size += size;
            HeldImageFrame { size, segment_count: 0 }
        });
        image_frame.segment_count += 1;
    }

    fn let_go(&mut self, id: u64) {
        let image_frame = self.held.get_mut(&id).expect("a segment holds the image frame");
        image_frame.segment_count -= 1;
        if image_frame.segment_count == 0 {
            self.size -= image_frame.size;
            self.held.remove(&id);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Read {
    canvas_read: CanvasId,
    position: StreamPosition,
    reader: CanvasId,
}

/// A canvas, and the position up to which it is to draw what it recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Goal {
    pub canvas_id: CanvasId,
    pub position: StreamPosition,
}

pub struct SegmentToDraw<T> {
    pub canvas_id: CanvasId,
    pub position: StreamPosition,
    pub commands: T,
}

pub struct Recordings<T> {
    recordings: HashMap<CanvasId, Recording<T>>,
    /// The reads of the segments that are not drawn yet.
    reads: BTreeSet<Read>,
    image_frames: HeldImageFrames,
    latest_position: StreamPosition,
    size: usize,
}

impl<T> Default for Recordings<T> {
    fn default() -> Self {
        Self {
            recordings: HashMap::new(),
            reads: BTreeSet::new(),
            image_frames: HeldImageFrames::default(),
            latest_position: StreamPosition::default(),
            size: 0,
        }
    }
}

impl<T> Recordings<T> {
    pub fn record(&mut self, canvas_id: CanvasId, segment: Segment<T>) {
        self.latest_position.0 += 1;
        let position = self.latest_position;
        self.reads.extend(segment.canvases_read.iter().map(|&canvas_read| Read {
            canvas_read,
            position,
            reader: canvas_id,
        }));
        for &(id, size) in &segment.image_frames {
            self.image_frames.hold(id, size);
        }
        self.size += segment.size;
        let recording = self.recordings.entry(canvas_id).or_default();
        recording.size += segment.size;
        if segment.replaces_every_pixel {
            recording.latest_segment_that_replaces_every_pixel = Some(position);
        }
        recording.segments.push_back(RecordedSegment { position, segment });
    }

    pub fn latest_position(&self) -> StreamPosition {
        self.latest_position
    }

    pub fn size(&self) -> usize {
        self.size
    }

    pub fn size_of_canvas(&self, canvas_id: CanvasId) -> usize {
        self.recordings.get(&canvas_id).map_or(0, |recording| recording.size)
    }

    pub fn image_frame_count(&self) -> usize {
        self.image_frames.held.len()
    }

    pub fn size_of_image_frames(&self) -> usize {
        self.image_frames.size
    }

    /// The canvas with the segment that has waited the longest.
    pub fn canvas_that_waited_longest(&self) -> Option<CanvasId> {
        self.recordings
            .iter()
            .filter_map(|(&canvas_id, recording)| Some((recording.segments.front()?.position, canvas_id)))
            .min()
            .map(|(_, canvas_id)| canvas_id)
    }

    /// Whether the canvas has not drawn all that it recorded up to the position.
    pub fn has_segment_up_to(&self, canvas_id: CanvasId, position: StreamPosition) -> bool {
        self.first_segment(canvas_id)
            .is_some_and(|segment| segment.position <= position)
    }

    /// The canvases that are still to read pixels that the canvas has now or has recorded.
    pub fn goals_of_readers(&self, canvas_id: CanvasId) -> Vec<Goal> {
        self.reads_of(canvas_id)
            .map(|read| Goal {
                canvas_id: read.reader,
                position: read.position,
            })
            .collect()
    }

    /// Takes what the canvas recorded before it last replaced every pixel, in order. Nothing where some of that is still
    /// to be seen: by a canvas that reads it, or as what the canvas recorded up to `position_shown`.
    pub fn take_overwritten_segments(&mut self, canvas_id: CanvasId, position_shown: StreamPosition) -> Vec<T> {
        let Some(recording) = self.recordings.get(&canvas_id) else {
            return Vec::new();
        };
        let (Some(first), Some(end)) = (
            recording.segments.front().map(|segment| segment.position),
            recording.latest_segment_that_replaces_every_pixel,
        ) else {
            return Vec::new();
        };
        if first >= end {
            return Vec::new();
        }
        let is_seen_at = |position| (first..end).contains(&position);
        if is_seen_at(position_shown) || self.reads_of(canvas_id).any(|read| is_seen_at(read.position)) {
            return Vec::new();
        }
        let count = recording.segments.partition_point(|segment| segment.position < end);
        (0..count)
            .filter_map(|_| self.take_first_segment(canvas_id))
            .map(|segment| segment.commands)
            .collect()
    }

    pub fn forget_canvas(&mut self, canvas_id: CanvasId) {
        while self.take_first_segment(canvas_id).is_some() {}
        self.recordings.remove(&canvas_id);
    }

    /// Takes the next segment that has to be drawn for the canvases of `goals` to hold what they recorded up to there.
    /// It adds goals of its own for the canvases that have to draw first, and removes each goal once it is reached.
    pub fn take_next_segment_to_draw(&mut self, goals: &mut Vec<Goal>) -> Option<SegmentToDraw<T>> {
        while let Some(&goal) = goals.last() {
            let next = self.first_segment(goal.canvas_id);
            let Some(next) = next.filter(|next| next.position <= goal.position) else {
                goals.pop();
                continue;
            };
            // Each goal added here lies before the segment that waits for it, so this comes to an end.
            let first_read = self.reads_of(goal.canvas_id).next();
            if let Some(read) = first_read.filter(|read| read.position < next.position) {
                goals.push(Goal {
                    canvas_id: read.reader,
                    position: read.position,
                });
                continue;
            }
            let has_earlier_segment = |&canvas_id: &CanvasId| {
                self.first_segment(canvas_id)
                    .is_some_and(|segment| segment.position < next.position)
            };
            let goal_count = goals.len();
            let canvases_to_draw_first = next.segment.canvases_read.iter().copied().filter(has_earlier_segment);
            goals.extend(canvases_to_draw_first.map(|canvas_id| Goal {
                canvas_id,
                position: next.position,
            }));
            if goals.len() > goal_count {
                continue;
            }
            return self.take_first_segment(goal.canvas_id);
        }
        None
    }

    fn first_segment(&self, canvas_id: CanvasId) -> Option<&RecordedSegment<T>> {
        self.recordings.get(&canvas_id)?.segments.front()
    }

    fn reads_of(&self, canvas_read: CanvasId) -> impl Iterator<Item = Read> {
        let first = Read {
            canvas_read,
            position: StreamPosition::default(),
            reader: CanvasId(0),
        };
        self.reads
            .range(first..)
            .copied()
            .take_while(move |read| read.canvas_read == canvas_read)
    }

    fn take_first_segment(&mut self, canvas_id: CanvasId) -> Option<SegmentToDraw<T>> {
        let recording = self.recordings.get_mut(&canvas_id)?;
        let RecordedSegment { position, segment } = recording.segments.pop_front()?;
        recording.size -= segment.size;
        self.size -= segment.size;
        for canvas_read in segment.canvases_read {
            self.reads.remove(&Read {
                canvas_read,
                position,
                reader: canvas_id,
            });
        }
        for (id, _) in segment.image_frames {
            self.image_frames.let_go(id);
        }
        Some(SegmentToDraw {
            canvas_id,
            position,
            commands: segment.commands,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: CanvasId = CanvasId(1);
    const B: CanvasId = CanvasId(2);
    const C: CanvasId = CanvasId(3);

    fn record(recordings: &mut Recordings<&'static str>, canvas_id: CanvasId, name: &'static str, reads: &[CanvasId]) {
        recordings.record(
            canvas_id,
            Segment {
                commands: name,
                canvases_read: reads.to_vec(),
                image_frames: Vec::new(),
                replaces_every_pixel: name.starts_with("clear"),
                size: 1,
            },
        );
    }

    fn draw_up_to(
        recordings: &mut Recordings<&'static str>,
        canvas_id: CanvasId,
        position: StreamPosition,
    ) -> Vec<&'static str> {
        let mut goals = vec![Goal { canvas_id, position }];
        std::iter::from_fn(|| recordings.take_next_segment_to_draw(&mut goals))
            .map(|segment| segment.commands)
            .collect()
    }

    fn draw_all_of(recordings: &mut Recordings<&'static str>, canvas_id: CanvasId) -> Vec<&'static str> {
        let latest = recordings.latest_position();
        draw_up_to(recordings, canvas_id, latest)
    }

    #[test]
    fn a_canvas_draws_all_it_recorded_without_the_canvases_it_has_nothing_to_do_with() {
        let mut recordings = Recordings::default();
        record(&mut recordings, A, "a1", &[]);
        record(&mut recordings, B, "b1", &[]);
        record(&mut recordings, A, "a2", &[]);
        record(&mut recordings, B, "b2", &[]);
        assert_eq!(draw_all_of(&mut recordings, A), ["a1", "a2"]);
        assert_eq!((recordings.size(), recordings.size_of_canvas(B)), (2, 2));
        assert_eq!(draw_all_of(&mut recordings, B), ["b1", "b2"]);
        assert_eq!(recordings.size(), 0);
    }

    #[test]
    fn a_canvas_stops_at_the_position_asked_for() {
        let mut recordings = Recordings::default();
        record(&mut recordings, A, "a1", &[]);
        let position = recordings.latest_position();
        record(&mut recordings, A, "a2", &[]);
        assert_eq!(draw_up_to(&mut recordings, A, position), ["a1"]);
        assert_eq!(draw_all_of(&mut recordings, A), ["a2"]);
    }

    #[test]
    fn a_canvas_that_is_read_first_draws_what_it_recorded_before_the_read_and_nothing_after_it() {
        let mut recordings = Recordings::default();
        record(&mut recordings, A, "a before", &[]);
        record(&mut recordings, B, "b reads a", &[A]);
        record(&mut recordings, A, "a after", &[]);
        assert_eq!(draw_all_of(&mut recordings, B), ["a before", "b reads a"]);
        assert_eq!(draw_all_of(&mut recordings, A), ["a after"]);
    }

    #[test]
    fn a_canvas_first_has_its_readers_draw_before_it_draws_what_it_recorded_after_the_read() {
        let mut recordings = Recordings::default();
        record(&mut recordings, A, "a before", &[]);
        record(&mut recordings, B, "b", &[]);
        record(&mut recordings, B, "b reads a", &[A]);
        record(&mut recordings, A, "a after", &[]);
        record(&mut recordings, B, "b after", &[]);
        assert_eq!(
            draw_all_of(&mut recordings, A),
            ["a before", "b", "b reads a", "a after"]
        );
        assert_eq!(recordings.canvas_that_waited_longest(), Some(B));
    }

    #[test]
    fn canvases_that_read_each_other_in_turn_draw_in_the_order_they_recorded() {
        let mut recordings = Recordings::default();
        for _ in 0..10_000 {
            record(&mut recordings, A, "a", &[B]);
            record(&mut recordings, B, "b", &[A]);
        }
        let drawn = draw_all_of(&mut recordings, B);
        assert_eq!(drawn.len(), 20_000);
        assert!(drawn.chunks(2).all(|pair| pair == ["a", "b"]));
    }

    #[test]
    fn the_readers_of_a_canvas_that_goes_away_draw_what_they_read_of_it() {
        let mut recordings = Recordings::default();
        record(&mut recordings, A, "a", &[]);
        record(&mut recordings, B, "b reads a", &[A]);
        record(&mut recordings, B, "b after", &[]);
        record(&mut recordings, C, "c reads a and b", &[A, B]);
        record(&mut recordings, A, "a after", &[]);
        let mut goals = recordings.goals_of_readers(A);
        let mut drawn = Vec::new();
        while let Some(segment) = recordings.take_next_segment_to_draw(&mut goals) {
            drawn.push(segment.commands);
        }
        assert_eq!(drawn, ["a", "b reads a", "b after", "c reads a and b"]);
        assert_eq!(recordings.canvas_that_waited_longest(), Some(A));
        recordings.forget_canvas(A);
        assert_eq!((recordings.size(), recordings.canvas_that_waited_longest()), (0, None));
    }

    #[test]
    fn an_image_frame_counts_once_until_no_segment_holds_it() {
        let mut recordings = Recordings::default();
        for (canvas_id, image_frames) in [(A, vec![(1, 10), (2, 20)]), (A, vec![(1, 10)]), (B, vec![(1, 10)])] {
            let segment = Segment {
                commands: "",
                canvases_read: Vec::new(),
                image_frames,
                replaces_every_pixel: false,
                size: 1,
            };
            recordings.record(canvas_id, segment);
        }
        let held = |recordings: &Recordings<_>| (recordings.image_frame_count(), recordings.size_of_image_frames());
        assert_eq!(held(&recordings), (2, 30));
        draw_all_of(&mut recordings, A);
        assert_eq!(held(&recordings), (1, 10));
        recordings.forget_canvas(B);
        assert_eq!(held(&recordings), (0, 0));
    }

    #[test]
    fn what_a_canvas_recorded_before_it_replaced_every_pixel_is_taken_unless_it_is_still_to_be_seen() {
        let mut recordings = Recordings::default();
        let nothing_shown = StreamPosition::default();
        record(&mut recordings, A, "a1", &[]);
        record(&mut recordings, A, "a2", &[B]);
        assert!(recordings.take_overwritten_segments(A, nothing_shown).is_empty());
        let shown = recordings.latest_position();
        record(&mut recordings, A, "clear a", &[]);
        record(&mut recordings, A, "a3", &[]);
        assert!(recordings.take_overwritten_segments(A, shown).is_empty());
        let shown = recordings.latest_position();
        assert_eq!(recordings.take_overwritten_segments(A, shown), ["a1", "a2"]);
        assert!(recordings.goals_of_readers(B).is_empty());
        assert_eq!((recordings.size(), recordings.size_of_canvas(A)), (2, 2));

        record(&mut recordings, B, "b reads a", &[A]);
        record(&mut recordings, A, "clear a again", &[]);
        record(&mut recordings, B, "clear b", &[A]);
        assert!(recordings.take_overwritten_segments(A, nothing_shown).is_empty());
        assert_eq!(recordings.take_overwritten_segments(B, nothing_shown), ["b reads a"]);
        assert_eq!(
            recordings.take_overwritten_segments(A, nothing_shown),
            ["clear a", "a3"]
        );
        assert_eq!(draw_all_of(&mut recordings, B), ["clear a again", "clear b"]);
    }
}
