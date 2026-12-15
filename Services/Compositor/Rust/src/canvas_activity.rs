/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Which canvases are still: new 2D canvases, and those that came to rest by showing the same content for a while. A
//! canvas stops being still once it changes twice in short succession, so one that is drawn once, or anew now and then,
//! stays still.

use crate::host::WebContentClientId;
use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::display_list::commands::CanvasId;
use std::collections::HashMap;

pub const TIME_UNTIL_CANVAS_COMES_TO_REST: Duration = Duration::from_milliseconds(1000);

/// Shorter than the time until a canvas comes to rest, so that a canvas that changes at a steady pace between the two
/// stays as it is, whether still or not.
pub const LONGEST_TIME_BETWEEN_CHANGES_OF_ANIMATED_CANVAS: Duration = Duration::from_milliseconds(500);

/// Each time other canvases are still, the contexts that draw them plan their layers anew, so canvases that come to
/// rest shortly after one another are told together.
pub const LONGEST_WAIT_FOR_MORE_CANVASES_TO_COME_TO_REST: Duration = Duration::from_milliseconds(250);

struct Canvas {
    client: WebContentClientId,
    /// None until a new canvas first presents.
    changed_at: Option<MonotonicTime>,
    is_still: bool,
    is_at_rest: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CanvasThatCameToRest {
    pub client: WebContentClientId,
    pub canvas: CanvasId,
    pub became_still: bool,
}

#[derive(Default)]
pub struct CanvasActivity {
    // NB: The compositor hands out the IDs of the canvases of every client, so an ID names one canvas only.
    canvases: HashMap<CanvasId, Canvas>,
}

impl CanvasActivity {
    pub fn still_canvas_was_created(&mut self, client: WebContentClientId, canvas: CanvasId) {
        self.canvases.entry(canvas).or_insert(Canvas {
            client,
            changed_at: None,
            is_still: true,
            is_at_rest: true,
        });
    }

    /// Answers whether the canvas stopped being still.
    pub fn canvas_changed(&mut self, client: WebContentClientId, canvas: CanvasId, now: MonotonicTime) -> bool {
        let entry = self.canvases.entry(canvas).or_insert(Canvas {
            client,
            changed_at: None,
            is_still: false,
            is_at_rest: false,
        });
        if entry.client != client {
            return false;
        }
        let stops_being_still = entry.is_still
            && entry
                .changed_at
                .is_some_and(|changed_at| now - changed_at <= LONGEST_TIME_BETWEEN_CHANGES_OF_ANIMATED_CANVAS);
        if stops_being_still {
            entry.is_still = false;
        }
        entry.changed_at = Some(now);
        entry.is_at_rest = false;
        stops_being_still
    }

    pub fn canvas_was_destroyed(&mut self, client: WebContentClientId, canvas: CanvasId) {
        if self.canvases.get(&canvas).is_some_and(|entry| entry.client == client) {
            self.canvases.remove(&canvas);
        }
    }

    pub fn forget_client(&mut self, client: WebContentClientId) {
        self.canvases.retain(|_, canvas| canvas.client != client);
    }

    pub fn is_still(&self, client: WebContentClientId, canvas: CanvasId) -> bool {
        self.canvases
            .get(&canvas)
            .is_some_and(|entry| entry.client == client && entry.is_still)
    }

    pub fn time_next_canvas_comes_to_rest(&self) -> Option<MonotonicTime> {
        self.canvases
            .values()
            .filter(|canvas| !canvas.is_at_rest)
            .filter_map(|canvas| Some(canvas.changed_at? + TIME_UNTIL_CANVAS_COMES_TO_REST))
            .min()
    }

    /// Each canvas that came to rest is told once.
    pub fn take_canvases_that_came_to_rest(&mut self, now: MonotonicTime) -> Vec<CanvasThatCameToRest> {
        let mut canvases_that_came_to_rest: Vec<CanvasThatCameToRest> = self
            .canvases
            .iter_mut()
            .filter(|(_, canvas)| {
                !canvas.is_at_rest
                    && canvas
                        .changed_at
                        .is_some_and(|changed_at| now - changed_at >= TIME_UNTIL_CANVAS_COMES_TO_REST)
            })
            .map(|(&id, canvas)| {
                canvas.is_at_rest = true;
                CanvasThatCameToRest {
                    client: canvas.client,
                    canvas: id,
                    became_still: !std::mem::replace(&mut canvas.is_still, true),
                }
            })
            .collect();
        canvases_that_came_to_rest.sort_unstable_by_key(|canvas| canvas.canvas);
        canvases_that_came_to_rest
    }

    pub fn still_canvases_among(&self, client: WebContentClientId, canvas_ids: &[u64]) -> Vec<CanvasId> {
        canvas_ids
            .iter()
            .map(|&id| CanvasId(id))
            .filter(|&canvas| self.is_still(client, canvas))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIENT: WebContentClientId = WebContentClientId(1);
    const CANVAS: CanvasId = CanvasId(7);

    fn at(milliseconds: i64) -> MonotonicTime {
        MonotonicTime::from_nanoseconds(0) + Duration::from_milliseconds(milliseconds)
    }

    #[test]
    fn a_canvas_comes_to_rest_and_is_still_after_showing_the_same_content_for_a_while() {
        let mut activity = CanvasActivity::default();
        assert!(!activity.canvas_changed(CLIENT, CANVAS, at(0)));
        assert!(!activity.canvas_changed(CLIENT, CANVAS, at(400)));
        assert_eq!(activity.time_next_canvas_comes_to_rest(), Some(at(1400)));
        assert_eq!(activity.take_canvases_that_came_to_rest(at(1399)), []);
        assert!(!activity.is_still(CLIENT, CANVAS));

        assert_eq!(
            activity.take_canvases_that_came_to_rest(at(1400)),
            [CanvasThatCameToRest {
                client: CLIENT,
                canvas: CANVAS,
                became_still: true
            }]
        );
        assert!(activity.is_still(CLIENT, CANVAS));
        assert_eq!(activity.still_canvases_among(CLIENT, &[3, 7, 9]), [CANVAS]);
        assert_eq!(activity.still_canvases_among(WebContentClientId(2), &[3, 7, 9]), []);
        // A canvas at rest is told once.
        assert_eq!(activity.time_next_canvas_comes_to_rest(), None);
        assert_eq!(activity.take_canvases_that_came_to_rest(at(5000)), []);
    }

    #[test]
    fn a_canvas_created_still_stays_still_until_it_changes_twice_in_short_succession() {
        let mut activity = CanvasActivity::default();
        activity.still_canvas_was_created(CLIENT, CANVAS);
        assert!(activity.is_still(CLIENT, CANVAS));
        // It has nothing to let go of before it first changes.
        assert_eq!(activity.time_next_canvas_comes_to_rest(), None);

        assert!(!activity.canvas_changed(CLIENT, CANVAS, at(0)));
        assert!(activity.is_still(CLIENT, CANVAS));
        assert!(activity.canvas_changed(CLIENT, CANVAS, at(16)));
        assert!(!activity.is_still(CLIENT, CANVAS));
    }

    #[test]
    fn a_still_canvas_drawn_anew_now_and_then_stays_still() {
        let mut activity = CanvasActivity::default();
        activity.canvas_changed(CLIENT, CANVAS, at(0));
        activity.take_canvases_that_came_to_rest(at(1000));

        assert!(!activity.canvas_changed(CLIENT, CANVAS, at(2000)));
        assert!(!activity.canvas_changed(CLIENT, CANVAS, at(2600)));
        assert!(activity.is_still(CLIENT, CANVAS));
        // It comes to rest again, as what it presents from can be let go of again.
        assert_eq!(
            activity.take_canvases_that_came_to_rest(at(3600)),
            [CanvasThatCameToRest {
                client: CLIENT,
                canvas: CANVAS,
                became_still: false
            }]
        );
    }

    #[test]
    fn a_still_canvas_that_changes_twice_in_short_succession_stops_being_still() {
        let mut activity = CanvasActivity::default();
        activity.canvas_changed(CLIENT, CANVAS, at(0));
        activity.take_canvases_that_came_to_rest(at(1000));

        assert!(!activity.canvas_changed(CLIENT, CANVAS, at(2000)));
        assert!(activity.canvas_changed(CLIENT, CANVAS, at(2016)));
        assert!(!activity.is_still(CLIENT, CANVAS));
        // It stays animated while it changes before it comes to rest.
        assert!(!activity.canvas_changed(CLIENT, CANVAS, at(2900)));
        assert_eq!(activity.take_canvases_that_came_to_rest(at(3800)), []);
        assert!(!activity.is_still(CLIENT, CANVAS));
        assert_eq!(
            activity.take_canvases_that_came_to_rest(at(3900)),
            [CanvasThatCameToRest {
                client: CLIENT,
                canvas: CANVAS,
                became_still: true
            }]
        );
    }

    #[test]
    fn a_client_does_not_change_or_destroy_the_canvas_of_another() {
        let mut activity = CanvasActivity::default();
        activity.canvas_changed(CLIENT, CANVAS, at(0));
        activity.take_canvases_that_came_to_rest(at(1000));
        let other_client = WebContentClientId(2);
        assert!(!activity.canvas_changed(other_client, CANVAS, at(2000)));
        assert!(!activity.canvas_changed(other_client, CANVAS, at(2001)));
        activity.canvas_was_destroyed(other_client, CANVAS);
        assert!(activity.is_still(CLIENT, CANVAS));

        activity.forget_client(CLIENT);
        assert!(!activity.is_still(CLIENT, CANVAS));
    }
}
