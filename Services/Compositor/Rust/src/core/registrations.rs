/*
 * Copyright (c) 2027-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::host::{PresentationId, WebContentClientId};
use std::cell::RefCell;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Source {
    WebContent(WebContentClientId),
    RenderClock(WebContentClientId),
    Presentation(PresentationId),
}

// Only the control connection advances the registration number. A marker on another connection leaves everything
// after it in that connection's own queue until the control connection catches up.
#[derive(Default)]
pub(super) struct Registrations {
    completed: u64,
    waiting: RefCell<HashMap<Source, u64>>,
}

impl Registrations {
    pub(super) fn after(&self, source: Source, registration: u64) {
        if registration > self.completed {
            self.waiting.borrow_mut().insert(source, registration);
        }
    }

    pub(super) fn waiting(&self, source: Source, peer_is_gone: bool) -> bool {
        // The disconnect itself is dispatched after the last queued message.
        if peer_is_gone {
            self.forget(source);
            return false;
        }
        self.waiting.borrow().contains_key(&source)
    }

    pub(super) fn forget(&self, source: Source) {
        self.waiting.borrow_mut().remove(&source);
    }

    pub(super) fn complete(&mut self, registration: u64, mut resume: impl FnMut(Source)) {
        self.completed = self.completed.max(registration);
        self.waiting.get_mut().retain(|&source, required| {
            if *required > self.completed {
                return true;
            }
            resume(source);
            false
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_connections_that_raced_a_registration_wait_for_it() {
        let mut registrations = Registrations::default();
        let page = Source::WebContent(WebContentClientId(1));
        let frame = Source::WebContent(WebContentClientId(2));
        let clock = Source::RenderClock(WebContentClientId(2));
        let presentation = Source::Presentation(PresentationId(1));
        registrations.complete(1, |_| unreachable!());
        registrations.after(page, 1);
        registrations.after(frame, 2);
        registrations.after(clock, 2);
        registrations.after(presentation, 3);
        assert!(!registrations.waiting(page, false));
        assert!(registrations.waiting(frame, false));
        assert!(registrations.waiting(clock, false));

        let mut resumed = Vec::new();
        registrations.complete(2, |source| resumed.push(source));
        assert_eq!(resumed.len(), 2);
        assert!(resumed.contains(&frame));
        assert!(resumed.contains(&clock));
        assert!(!registrations.waiting(frame, false));
        assert!(registrations.waiting(presentation, false));
        registrations.complete(3, |source| resumed.push(source));
        assert_eq!(resumed[2..], [presentation]);
        registrations.complete(3, |_| unreachable!());
    }

    #[test]
    fn disconnect_drains_a_connection_even_without_a_registration() {
        let registrations = Registrations::default();
        let client = WebContentClientId(1);
        for source in [Source::WebContent(client), Source::RenderClock(client)] {
            registrations.after(source, u64::MAX);
            assert!(registrations.waiting(source, false));
            assert!(!registrations.waiting(source, true));
            assert!(!registrations.waiting(source, false));
        }
    }

    #[test]
    fn closing_a_client_or_replacing_the_compositor_drops_its_waits() {
        let page = Source::WebContent(WebContentClientId(1));
        let replacement = Source::WebContent(WebContentClientId(2));
        let mut original = Registrations::default();
        original.after(page, 4);
        original.forget(page);
        original.after(replacement, 5);
        original.complete(4, |_| unreachable!());
        let mut restarted = Registrations::default();
        restarted.after(replacement, 5);
        original.complete(5, |source| assert_eq!(source, replacement));
        assert!(restarted.waiting(replacement, false));
        restarted.complete(6, |source| assert_eq!(source, replacement));
        assert!(!restarted.waiting(replacement, false));
    }
}
