/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Which scrollers of a context besides the document's are in use: those that were scrolled a short while ago, by
//! anything, and those the pointer rests over, which a wheel would scroll next. Layers are planned with these alone
//! as scrollers, so that what any other scroller holds is painted with what is around it.

use libcompositing_rust::display_list::placement::MAXIMUM_SCROLLER_SPACE_COUNT;
use libcompositing_rust::scrolling::AsyncScrollNodeStableID;
use libcompositing_rust::time::Duration;

/// A scroller that was not used between two checks stops being in use, so it stays in use for one to two times this
/// after its last use. The time is long because layers are planned anew, and tiles rastered anew, both as a scroller
/// stops being in use and as it comes into use again.
pub const TIME_BETWEEN_CHECKS_OF_SCROLLERS_IN_USE: Duration = Duration::from_milliseconds(10_000);

/// Long enough that a pointer on its way elsewhere does not rest over what it crosses, and short enough that the
/// layers of a scroller are there by the time a hand that moved the pointer over it turns the wheel.
pub const TIME_UNTIL_POINTER_RESTS: Duration = Duration::from_milliseconds(60);

/// As many as get raster spaces next to the document's scroller, so that every scroller in use can have one.
pub const MAXIMUM_COUNT_OF_SCROLLERS_IN_USE: usize = MAXIMUM_SCROLLER_SPACE_COUNT - 1;

struct ScrollerInUse {
    scroller: AsyncScrollNodeStableID,
    was_used_since_last_check: bool,
    pointer_rests_over_it: bool,
}

#[derive(Default)]
pub struct ScrollersInUse {
    // The one used longest ago comes first.
    scrollers: Vec<ScrollerInUse>,
}

impl ScrollersInUse {
    pub fn is_empty(&self) -> bool {
        self.scrollers.is_empty()
    }

    pub fn scrollers(&self) -> impl Iterator<Item = AsyncScrollNodeStableID> {
        self.scrollers.iter().map(|scroller_in_use| scroller_in_use.scroller)
    }

    /// Answers whether other scrollers are in use than before. One more scroller than can be in use takes the place of
    /// the one used longest ago.
    pub fn scroller_was_used(&mut self, scroller: AsyncScrollNodeStableID) -> bool {
        self.note_use_of(scroller, false)
    }

    /// The pointer rests over what a wheel there would scroll. Answers whether other scrollers are in use than before.
    pub fn pointer_came_to_rest_over(&mut self, scrollers: &[AsyncScrollNodeStableID]) -> bool {
        self.pointer_stopped_resting();
        let mut other_scrollers_are_in_use = false;
        for &scroller in scrollers.iter().take(MAXIMUM_COUNT_OF_SCROLLERS_IN_USE) {
            other_scrollers_are_in_use |= self.note_use_of(scroller, true);
        }
        other_scrollers_are_in_use
    }

    /// The scrollers the pointer rested over stay in use as if used now.
    pub fn pointer_stopped_resting(&mut self) {
        for scroller_in_use in &mut self.scrollers {
            if std::mem::take(&mut scroller_in_use.pointer_rests_over_it) {
                scroller_in_use.was_used_since_last_check = true;
            }
        }
    }

    /// Answers whether other scrollers are in use than before.
    pub fn drop_scrollers_unused_since_last_check(&mut self) -> bool {
        let count_before = self.scrollers.len();
        self.scrollers.retain(|scroller_in_use| {
            scroller_in_use.was_used_since_last_check || scroller_in_use.pointer_rests_over_it
        });
        for scroller_in_use in &mut self.scrollers {
            scroller_in_use.was_used_since_last_check = false;
        }
        self.scrollers.len() != count_before
    }

    fn note_use_of(&mut self, scroller: AsyncScrollNodeStableID, pointer_rests_over_it: bool) -> bool {
        let position = self
            .scrollers
            .iter()
            .position(|scroller_in_use| scroller_in_use.scroller == scroller);
        let pointer_rests_over_it =
            pointer_rests_over_it || position.is_some_and(|position| self.scrollers[position].pointer_rests_over_it);
        if let Some(position) = position {
            self.scrollers.remove(position);
        } else if self.scrollers.len() == MAXIMUM_COUNT_OF_SCROLLERS_IN_USE {
            // No more scrollers than can be in use are under a resting pointer.
            let used_longest_ago = self
                .scrollers
                .iter()
                .position(|scroller_in_use| !scroller_in_use.pointer_rests_over_it)
                .unwrap_or(0);
            self.scrollers.remove(used_longest_ago);
        }
        self.scrollers.push(ScrollerInUse {
            scroller,
            was_used_since_last_check: true,
            pointer_rests_over_it,
        });
        position.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libcompositing_rust::display_list::commands::UniqueNodeId;
    use libcompositing_rust::scrolling::AsyncScrollNodeKind;

    fn scroller(node_id: i64) -> AsyncScrollNodeStableID {
        AsyncScrollNodeStableID {
            node_id: UniqueNodeId(node_id),
            kind: AsyncScrollNodeKind::Element,
            pseudo_element_type: 0,
        }
    }

    fn scrollers_in_use(scrollers_in_use: &ScrollersInUse) -> Vec<i64> {
        let mut node_ids: Vec<i64> = scrollers_in_use
            .scrollers()
            .map(|scroller| scroller.node_id.0)
            .collect();
        node_ids.sort_unstable();
        node_ids
    }

    #[test]
    fn a_scroller_stays_in_use_until_a_check_finds_it_unused_since_the_check_before() {
        let mut in_use = ScrollersInUse::default();
        assert!(in_use.scroller_was_used(scroller(1)));
        assert!(!in_use.scroller_was_used(scroller(1)));
        assert!(!in_use.drop_scrollers_unused_since_last_check());
        assert!(in_use.scroller_was_used(scroller(2)));
        assert!(in_use.drop_scrollers_unused_since_last_check());
        assert_eq!(scrollers_in_use(&in_use), [2]);
        assert!(in_use.drop_scrollers_unused_since_last_check());
        assert!(in_use.is_empty());
    }

    #[test]
    fn a_scroller_stays_in_use_while_the_pointer_rests_over_it() {
        let mut in_use = ScrollersInUse::default();
        assert!(in_use.pointer_came_to_rest_over(&[scroller(1), scroller(2)]));
        assert!(!in_use.scroller_was_used(scroller(1)));
        for _ in 0..3 {
            assert!(!in_use.drop_scrollers_unused_since_last_check());
        }
        // The pointer moved on to rest over another scroller.
        assert!(in_use.pointer_came_to_rest_over(&[scroller(2), scroller(3)]));
        assert!(!in_use.drop_scrollers_unused_since_last_check());
        assert!(in_use.drop_scrollers_unused_since_last_check());
        assert_eq!(scrollers_in_use(&in_use), [2, 3]);
        in_use.pointer_stopped_resting();
        assert!(!in_use.drop_scrollers_unused_since_last_check());
        assert!(in_use.drop_scrollers_unused_since_last_check());
        assert!(in_use.is_empty());
    }

    #[test]
    fn one_scroller_too_many_takes_the_place_of_the_one_used_longest_ago_that_the_pointer_is_not_over() {
        let mut in_use = ScrollersInUse::default();
        assert!(in_use.pointer_came_to_rest_over(&[scroller(0)]));
        let count = MAXIMUM_COUNT_OF_SCROLLERS_IN_USE as i64;
        for node_id in 1..count {
            assert!(in_use.scroller_was_used(scroller(node_id)));
        }
        assert!(!in_use.scroller_was_used(scroller(1)));
        assert!(in_use.scroller_was_used(scroller(count)));
        let mut expected: Vec<i64> = (0..=count).collect();
        expected.remove(2);
        assert_eq!(scrollers_in_use(&in_use), expected);
    }
}
