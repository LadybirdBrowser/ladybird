/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The segments of a batch of the stream that WebContent shares between its 2D canvases. The commands of a canvas go
//! into as few segments as can be, so that the Compositor has few of them to prepare and to keep in order.

use libcompositing_rust::display_list::commands::CanvasId;
use libcompositing_rust::ipc_types::Compositing_Canvas2DCommandStreamSegment;
use std::collections::HashMap;

/// The most room that the tapes of the segments of a batch make for the records to come.
const LARGEST_TAPE_CAPACITY_HINT: usize = 64 * 1024;

/// The serial of the connection that made the canvas, and the canvas.
pub(crate) type CanvasOfConnection = (u64, CanvasId);

struct PendingSegment {
    connection_serial: u64,
    segment: Compositing_Canvas2DCommandStreamSegment,
}

/// The indices of the last segments that concern a canvas.
#[derive(Clone, Copy, Default)]
struct LastSegments {
    drawing_into_canvas: Option<usize>,
    reading_canvas: Option<usize>,
}

#[derive(Default)]
pub(crate) struct PendingSegments {
    segments: Vec<PendingSegment>,
    last_segments: HashMap<CanvasOfConnection, LastSegments>,
    /// The room that the tapes of the segments took when they started.
    reserved_tape_capacity: usize,
}

impl PendingSegments {
    pub(crate) fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    /// Has `write` append the record of a command for the canvas, which reads the pixels of `canvas_read`, if any, to
    /// the tape it goes on, and answers how many bytes the record takes.
    ///
    /// OPTIMIZATION: The tapes together make room for `expected_size` bytes from the start, up to a limit, so that they
    ///               do not grow and move again and again as the records of canvases that keep drawing come in.
    pub(crate) fn append_command(
        &mut self,
        canvas: CanvasOfConnection,
        canvas_read: Option<CanvasOfConnection>,
        expected_size: usize,
        write: impl FnOnce(&mut Vec<u8>),
    ) -> usize {
        let index = self.segment_for_command(canvas, canvas_read).unwrap_or_else(|| {
            let capacity = expected_size
                .min(LARGEST_TAPE_CAPACITY_HINT)
                .saturating_sub(self.reserved_tape_capacity);
            self.reserved_tape_capacity += capacity;
            self.add_segment(canvas, Vec::with_capacity(capacity))
        });
        if let Some(canvas_read) = canvas_read {
            self.last_segments.entry(canvas_read).or_default().reading_canvas = Some(index);
        }
        let tape = &mut self.segments[index].segment.tape;
        let size_before = tape.len();
        write(tape);
        tape.len() - size_before
    }

    pub(crate) fn record_present(&mut self, canvas: CanvasOfConnection) {
        let last_segments = self.last_segments.get(&canvas);
        let index = last_segments
            .and_then(|segments| segments.drawing_into_canvas)
            .unwrap_or_else(|| self.add_segment(canvas, Vec::new()));
        self.segments[index].segment.present = true;
    }

    /// The segment that already holds commands of the canvas and that another one of them can go into. A command that
    /// reads a canvas has to stay behind what was drawn into that canvas before it, and ahead of what is drawn into it
    /// afterwards.
    fn segment_for_command(
        &self,
        canvas: CanvasOfConnection,
        canvas_read: Option<CanvasOfConnection>,
    ) -> Option<usize> {
        let last_index = self.segments.len().checked_sub(1)?;
        let last = &self.segments[last_index];
        let index = if (last.connection_serial, last.segment.canvas_id) == canvas {
            last_index
        } else {
            let last_segments = self.last_segments.get(&canvas)?;
            let index = last_segments.drawing_into_canvas?;
            let is_after = |other: Option<usize>| other.is_some_and(|other| other > index);
            let last_segments_of_canvas_read = canvas_read.and_then(|canvas_read| self.last_segments.get(&canvas_read));
            if is_after(last_segments.reading_canvas)
                || is_after(last_segments_of_canvas_read.and_then(|segments| segments.drawing_into_canvas))
            {
                return None;
            }
            index
        };
        (!self.segments[index].segment.present).then_some(index)
    }

    fn add_segment(&mut self, canvas: CanvasOfConnection, tape: Vec<u8>) -> usize {
        let (connection_serial, canvas_id) = canvas;
        let index = self.segments.len();
        self.segments.push(PendingSegment {
            connection_serial,
            segment: Compositing_Canvas2DCommandStreamSegment {
                canvas_id,
                tape,
                present: false,
            },
        });
        self.last_segments.entry(canvas).or_default().drawing_into_canvas = Some(index);
        index
    }

    /// Appends the segments of a later batch. The commands to come go into segments behind them.
    pub(crate) fn append(&mut self, later: Self) {
        self.segments.extend(later.segments);
        self.last_segments.clear();
        self.reserved_tape_capacity += later.reserved_tape_capacity;
    }

    pub(crate) fn some_are_of_connection_after(&self, connection_serial: u64) -> bool {
        self.segments
            .iter()
            .any(|pending| pending.connection_serial > connection_serial)
    }

    pub(crate) fn keep_only_those_of_connection(&mut self, connection_serial: u64) {
        self.segments
            .retain(|pending| pending.connection_serial == connection_serial);
        self.last_segments.clear();
    }

    pub(crate) fn into_segments(self) -> Vec<Compositing_Canvas2DCommandStreamSegment> {
        self.segments.into_iter().map(|pending| pending.segment).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: CanvasId = CanvasId(1);
    const B: CanvasId = CanvasId(2);
    const C: CanvasId = CanvasId(3);

    fn draw(segments: &mut PendingSegments, canvas: CanvasId, command: u8) {
        segments.append_command((1, canvas), None, 0, |tape| tape.push(command));
    }

    fn draw_canvas(segments: &mut PendingSegments, canvas: CanvasId, command: u8, canvas_read: CanvasId) {
        segments.append_command((1, canvas), Some((1, canvas_read)), 0, |tape| tape.push(command));
    }

    fn contents(segments: &PendingSegments) -> Vec<(CanvasId, &[u8], bool)> {
        let segments = segments.segments.iter();
        segments
            .map(|pending| {
                let segment = &pending.segment;
                (segment.canvas_id, &segment.tape[..], segment.present)
            })
            .collect()
    }

    #[test]
    fn the_commands_of_a_canvas_are_together_where_canvases_draw_in_turn() {
        let mut segments = PendingSegments::default();
        for command in 0..3 {
            draw(&mut segments, A, command);
            draw(&mut segments, B, command);
        }
        segments.record_present((1, A));
        assert_eq!(contents(&segments), [(A, &[0, 1, 2][..], true), (B, &[0, 1, 2], false)]);
        draw(&mut segments, A, 3);
        draw(&mut segments, B, 3);
        assert_eq!(
            contents(&segments),
            [(A, &[0, 1, 2][..], true), (B, &[0, 1, 2, 3], false), (A, &[3], false)]
        );
    }

    #[test]
    fn a_draw_of_a_canvas_stays_between_the_commands_before_and_after_it() {
        let mut segments = PendingSegments::default();
        draw(&mut segments, A, 0);
        draw(&mut segments, B, 0);
        draw_canvas(&mut segments, A, 1, B);
        draw(&mut segments, B, 1);
        draw(&mut segments, A, 2);
        draw(&mut segments, C, 0);
        draw_canvas(&mut segments, C, 1, A);
        draw_canvas(&mut segments, A, 3, A);
        assert_eq!(
            contents(&segments),
            [
                (A, &[0][..], false),
                (B, &[0], false),
                (A, &[1, 2], false),
                (B, &[1], false),
                (C, &[0, 1], false),
                (A, &[3], false),
            ]
        );
    }

    #[test]
    fn commands_stay_behind_segments_whose_places_changed() {
        let mut segments = PendingSegments::default();
        draw(&mut segments, A, 0);
        draw(&mut segments, B, 0);
        segments.keep_only_those_of_connection(1);
        draw(&mut segments, A, 1);
        segments.record_present((1, B));
        assert_eq!(
            contents(&segments),
            [(A, &[0][..], false), (B, &[0], false), (A, &[1], false), (B, &[], true)]
        );
    }
}
