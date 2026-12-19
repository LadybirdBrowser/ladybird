/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! When the frames that Windows.Graphics.Capture delivers count as captured, how often the system is asked for them,
//! and which of them show the whole source.

use ak::time::{Duration, MonotonicTime};
use libmedia_rust::gfx::Size;

/// The least interval that the system is asked to deliver frames of a stream at, which leaves the stream the frames
/// that arrive early.
pub fn minimum_update_interval(interval: Duration) -> Duration {
    Duration::from_nanoseconds(interval.to_nanoseconds().wrapping_div(4).wrapping_mul(3))
}

/// When a frame was captured, on the clock that MonotonicTime reads, from the time of the system that it carries,
/// which counts 100 nanoseconds at a time on the same clock. The system dates some frames by when they are shown,
/// shortly after they arrive, and no frame is taken as captured after it arrived.
pub fn captured_at(system_relative_time_in_100ns: i64, arrived_at: MonotonicTime) -> MonotonicTime {
    let system_time = MonotonicTime::from_nanoseconds(system_relative_time_in_100ns.saturating_mul(100));
    system_time.min(arrived_at)
}

/// The part of a frame's texture that shows the source: all of the source, if the texture is at least as large. The
/// texture of a frame of a source that grew shows only part of it until the frame pool is recreated at the new size,
/// and the stream makes nothing of such a frame.
pub fn shown_source_size(content: Size<u32>, texture: Size<u32>) -> Option<Size<u32>> {
    let is_shown_whole = content.width() >= 1
        && content.height() >= 1
        && content.width() <= texture.width()
        && content.height() <= texture.height();
    is_shown_whole.then_some(content)
}

/// The size of the frames that the frame pool is to be recreated with, if a frame of content of the size arrived from
/// a pool of the size.
pub fn frame_pool_size_after_frame(content: Size<u32>, pool: Size<u32>) -> Option<Size<u32>> {
    (content != pool && content.width() >= 1 && content.height() >= 1).then_some(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(milliseconds: f64) -> MonotonicTime {
        MonotonicTime::from_nanoseconds((milliseconds * 1_000_000.0) as i64)
    }

    #[test]
    fn the_system_is_asked_for_frames_somewhat_more_often_than_the_rate() {
        assert_eq!(
            minimum_update_interval(Duration::from_milliseconds(40)),
            Duration::from_milliseconds(30)
        );
    }

    #[test]
    fn a_frame_counts_as_captured_no_later_than_it_arrived() {
        let arrived_at = at(1000.0);
        // Dated by when it is shown, 8 ms after it arrived.
        assert_eq!(captured_at(10_080_000, arrived_at), arrived_at);
        // Dated by when it was composed, 3 ms before it arrived.
        assert_eq!(captured_at(9_970_000, arrived_at), at(997.0));
    }

    #[test]
    fn a_frame_is_used_only_if_its_texture_shows_the_whole_source() {
        let size = |width, height| Size::new(width, height);
        assert_eq!(shown_source_size(size(800, 600), size(800, 600)), Some(size(800, 600)));
        // A source that shrank shows in the corner of the larger texture.
        assert_eq!(shown_source_size(size(640, 480), size(800, 600)), Some(size(640, 480)));
        // A source that grew, until the pool is recreated.
        assert_eq!(shown_source_size(size(1024, 600), size(800, 600)), None);
        assert_eq!(shown_source_size(size(800, 601), size(800, 600)), None);
        assert_eq!(shown_source_size(size(0, 600), size(800, 600)), None);
    }

    #[test]
    fn the_frame_pool_follows_the_size_of_the_source() {
        let size = |width, height| Size::new(width, height);
        assert_eq!(frame_pool_size_after_frame(size(800, 600), size(800, 600)), None);
        assert_eq!(
            frame_pool_size_after_frame(size(640, 480), size(800, 600)),
            Some(size(640, 480))
        );
        assert_eq!(
            frame_pool_size_after_frame(size(1024, 768), size(800, 600)),
            Some(size(1024, 768))
        );
        assert_eq!(frame_pool_size_after_frame(size(0, 0), size(800, 600)), None);
    }
}
