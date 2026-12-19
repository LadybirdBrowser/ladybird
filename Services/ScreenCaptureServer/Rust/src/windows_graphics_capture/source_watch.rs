/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What becomes of a source, which its streams follow. Windows.Graphics.Capture says nothing of a window that is
//! minimized, it only stops delivering frames, and does not always say that a source is gone, so the source is looked
//! at now and then, and whenever a frame arrives while its streams are muted. A window that is minimized or hidden
//! shows nothing, which mutes the streams of the source until it shows again, and a window or monitor that is gone ends
//! them.

use crate::backend::SourceEnd;

/// What a look at the source found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sighting {
    Shown,
    /// A window that is minimized or hidden.
    Hidden,
    Gone,
}

/// What the streams of the source are to be told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceChange {
    Muted,
    Unmuted,
    Ended(SourceEnd),
}

#[derive(Default)]
pub struct SourceWatch {
    is_hidden: bool,
    end: Option<SourceEnd>,
}

impl SourceWatch {
    pub fn sighted(&mut self, sighting: Sighting) -> Option<SourceChange> {
        match sighting {
            Sighting::Gone => self.ended(SourceEnd::Gone),
            Sighting::Hidden | Sighting::Shown if self.end.is_some() => None,
            Sighting::Hidden => (!self.is_hidden).then(|| {
                self.is_hidden = true;
                SourceChange::Muted
            }),
            Sighting::Shown => self.is_hidden.then(|| {
                self.is_hidden = false;
                SourceChange::Unmuted
            }),
        }
    }

    /// The source ended other than by being gone, such as when capturing it failed.
    pub fn ended(&mut self, end: SourceEnd) -> Option<SourceChange> {
        if self.end.is_some() {
            return None;
        }
        self.end = Some(end);
        Some(SourceChange::Ended(end))
    }

    pub fn is_muted(&self) -> bool {
        self.is_hidden
    }

    pub fn end(&self) -> Option<SourceEnd> {
        self.end
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_that_hides_mutes_until_it_shows_again() {
        let mut watch = SourceWatch::default();
        assert_eq!(watch.sighted(Sighting::Shown), None);
        assert!(!watch.is_muted());
        assert_eq!(watch.sighted(Sighting::Hidden), Some(SourceChange::Muted));
        assert!(watch.is_muted());
        assert_eq!(watch.sighted(Sighting::Hidden), None);
        assert_eq!(watch.sighted(Sighting::Shown), Some(SourceChange::Unmuted));
        assert!(!watch.is_muted());
        assert_eq!(watch.sighted(Sighting::Shown), None);
    }

    #[test]
    fn a_source_that_is_gone_ends_once_and_changes_no_more() {
        let mut watch = SourceWatch::default();
        assert_eq!(watch.sighted(Sighting::Hidden), Some(SourceChange::Muted));
        assert_eq!(
            watch.sighted(Sighting::Gone),
            Some(SourceChange::Ended(SourceEnd::Gone))
        );
        assert_eq!(watch.end(), Some(SourceEnd::Gone));
        assert_eq!(watch.sighted(Sighting::Gone), None);
        assert_eq!(watch.sighted(Sighting::Shown), None);
        assert_eq!(watch.ended(SourceEnd::Failed), None);
        assert_eq!(watch.end(), Some(SourceEnd::Gone));
    }

    #[test]
    fn a_source_whose_capture_failed_ends_for_that_reason() {
        let mut watch = SourceWatch::default();
        assert_eq!(
            watch.ended(SourceEnd::Failed),
            Some(SourceChange::Ended(SourceEnd::Failed))
        );
        assert_eq!(watch.sighted(Sighting::Gone), None);
        assert_eq!(watch.sighted(Sighting::Hidden), None);
    }
}
