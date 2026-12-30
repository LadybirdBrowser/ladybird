/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Which window each tab is in, where, and which window has the focus, as the Hub derives it for extensions.
//!
//! The UI sends one kind of message per window: a complete report of the window, at each change. The Hub keeps the
//! last report of each window, and derives everything that extensions see of windows from those reports and from the
//! lifetime of views: the placement of each tab, the windows, the focused window, the window that had the focus last,
//! and every event of tabs and windows, from the difference between what it derived before a change and after it.
//!
//! A tab that no report holds is a window of its own, as each view is in a browser without a UI. With a UI, such a tab
//! first waits a moment for a report, as a tab that the Hub opens exists before the UI inserts it, and a tab that moves
//! between windows leaves the report of one window before it is in the report of the other. A tab that waits keeps the
//! place that extensions last heard of, and a tab that extensions never heard of is none that they see yet.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

use ak::time::UnixDateTime;

use super::tabs;

/// How long a tab may be in no report of the UI before it becomes a window of its own, in milliseconds.
pub const UNREPORTED_TAB_GRACE_PERIOD_MS: u64 = 1000;

/// The most tabs that one report may hold. The model keeps those of a longer report that come first.
pub const MAX_TABS_PER_REPORT: usize = 10_000;

/// A time at which no tab that waits for a report stops waiting.
const NEVER: u64 = u64::MAX;

/// The state of a window, as the UI tells it.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/windows/WindowState
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(u8)]
pub enum WindowState {
    #[default]
    Normal,
    Minimized,
    Maximized,
    Fullscreen,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bounds {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

/// What the UI tells of one of its windows, all of it each time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    /// The UI's own name for the window, which the Hub maps to the ID that extensions see.
    pub key: u64,
    pub is_popup: bool,
    pub title_preface: String,
    pub state: WindowState,
    pub focused: bool,
    /// Whether the window closes. Its tabs close after this, and it says nothing more.
    pub closing: bool,
    pub bounds: Bounds,
    /// The views of the tabs in the order of the tab strip, where a tab that shows no page has none.
    pub slots: Vec<Option<u64>>,
    /// The position in `slots` of the tab that the window shows.
    pub current: Option<usize>,
    /// The view of the tab that the user moved, if a move made this report, which the order alone cannot always tell.
    pub moved: Option<u64>,
    /// Whether the window is a private one, as all of its tabs are.
    pub is_private: bool,
}

/// Where a tab is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Placement {
    pub window_id: u64,
    pub index: u32,
    /// Whether the tab is the one that its window shows.
    pub active: bool,
}

/// A window, as extensions see it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Window {
    pub id: u64,
    /// The UI's name for the window, if the UI reported it, which the Hub names it by in its requests to the UI.
    pub key: Option<u64>,
    pub state: WindowState,
    pub is_popup: bool,
    pub title_preface: String,
    pub bounds: Bounds,
    /// Whether the window is the one that has the focus.
    pub focused: bool,
    /// Whether the window is the one that had the focus last, of the windows that extensions see, which is the current
    /// window of a page in no window, as the top window is in other browsers.
    pub is_last_focused: bool,
    pub is_private: bool,
}

/// What changed, as the events of tabs and windows tell it.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    WindowCreated(u64),
    WindowBoundsChanged(u64),
    TabCreated(u64),
    TabRemoved {
        tab_id: u64,
        window_id: u64,
        is_window_closing: bool,
    },
    TabDetached {
        tab_id: u64,
        old_window_id: u64,
        old_position: u32,
    },
    TabAttached {
        tab_id: u64,
        new_window_id: u64,
        new_position: u32,
    },
    TabMoved {
        tab_id: u64,
        window_id: u64,
        from_index: u32,
        to_index: u32,
    },
    /// The tab became the one that its window shows, and with it the one tab of the window that is highlighted.
    TabActivated {
        tab_id: u64,
        previous_tab_id: Option<u64>,
        window_id: u64,
    },
    WindowRemoved(u64),
    /// The window that has the focus changed, to none if the focus left every window that extensions see.
    FocusChanged(Option<u64>),
}

#[derive(Debug)]
struct UiWindow {
    id: u64,
    report: Report,
    /// The order in which the reports came, so that a tab in two reports is in the window that told of it last.
    sequence: u64,
}

/// What the Hub derived, which the next derivation is compared with.
#[derive(Clone, Debug, Default)]
struct Derived {
    /// The tabs that are in a window, by the order of their windows and their places in them.
    tabs: Vec<(u64, Placement)>,
    windows: Vec<Window>,
    focused: Option<u64>,
}

impl Derived {
    fn placement_of(&self, tab_id: u64) -> Option<Placement> {
        self.tabs
            .iter()
            .find(|(id, _)| *id == tab_id)
            .map(|(_, placement)| *placement)
    }

    fn active_tab_of(&self, window_id: u64) -> Option<u64> {
        self.tabs
            .iter()
            .find(|(_, placement)| placement.window_id == window_id && placement.active)
            .map(|(id, _)| *id)
    }

    fn has_window(&self, window_id: u64) -> bool {
        self.windows.iter().any(|window| window.id == window_id)
    }
}

/// A tab can be announced in its own window before the UI tells us which tab it replaces.
#[derive(Debug, Default)]
struct PendingTabLinks {
    replaces: Option<u64>,
    opener_updated: bool,
    successor_updated: bool,
}

#[derive(Debug)]
pub(super) struct ClosedPage {
    url: String,
    pub title: String,
    pub icon: String,
}

impl ClosedPage {
    fn bytes(&self) -> usize {
        self.url.len() + self.title.len() + self.icon.len()
    }
}

#[derive(Debug, Default)]
pub struct WindowModel {
    /// The windows of the UI, in the order of their first reports.
    ui_windows: Vec<UiWindow>,
    /// The tabs that are windows of their own, with the IDs of those windows.
    own_windows: HashMap<u64, u64>,
    /// The views that are tabs, in the order in which they opened.
    tabs: Vec<u64>,
    /// The tabs that wait for a report of the UI, until the time in milliseconds after which they are windows of their
    /// own.
    awaiting_report: HashMap<u64, u64>,
    /// The window that the UI last told has the focus, by its key.
    focused_key: Option<u64>,
    /// The windows that extensions see that had the focus, the one that had it last first.
    focus_order: Vec<u64>,
    /// Where each tab was when extensions last heard of it, which a tab that waits for a report keeps.
    announced: HashMap<u64, Placement>,
    /// When each inactive tab last stopped being the one its window shows, or opened in the background.
    inactive_since: HashMap<u64, UnixDateTime>,
    /// The time a tab was last used, for the lifetime of the UI's saved session values.
    closed_last_accessed: HashMap<u64, UnixDateTime>,
    /// The page at the same time. Data URLs can be large, so limit the total size.
    closed_pages: HashMap<u64, ClosedPage>,
    closed_page_bytes: usize,
    /// The openers that extensions named for tabs, independent of the opener of a browsing context.
    openers: HashMap<u64, u64>,
    /// Opener changes caused by tab placement or lifetime, rather than an explicit tabs.update().
    changed_openers: HashSet<u64>,
    /// Which tab to select when the active tab closes. A successor can have several predecessors, and
    /// cycles are allowed. The UI gets the changed links so closing a tab never waits for the Hub.
    successors: HashMap<u64, u64>,
    changed_successors: HashSet<u64>,
    /// An unloaded tab has no view. Keep its links under the old view ID and remember its window
    /// so that moving it to another window still breaks the links.
    unloaded: HashMap<u64, u64>,
    /// Links to reconcile when the UI first reports the replacement's window.
    pending_tab_links: HashMap<u64, PendingTabLinks>,
    /// The tab of each window that extensions last heard became active.
    announced_active: HashMap<u64, u64>,
    derived: Derived,
    next_window_id: u64,
    next_sequence: u64,
    /// The private tabs and windows, as long as there may be events of them to tell.
    private_tabs: HashSet<u64>,
    private_windows: HashSet<u64>,
}

impl WindowModel {
    pub fn new() -> Self {
        Self {
            next_window_id: 1,
            ..Self::default()
        }
    }

    fn allocate_window_id(&mut self) -> u64 {
        let id = self.next_window_id;
        self.next_window_id += 1;
        id
    }

    /// The UI reported a window. `has_ui` tells whether a UI reports the windows of tabs at all, and `now` is the time
    /// in milliseconds. Returns the events, or None if the model did not take the report.
    pub fn report(&mut self, mut report: Report, has_ui: bool, now: u64) -> Option<Vec<Event>> {
        // NB: A report that is too long or that names no tab as current still tells the most of the window that it can,
        //     rather than leave the last report in its place.
        if report.slots.len() > MAX_TABS_PER_REPORT {
            static WARNED: AtomicBool = AtomicBool::new(false);
            if !WARNED.swap(true, Ordering::Relaxed) {
                eprintln!("A window reported more than {MAX_TABS_PER_REPORT} tabs, of which the others are left out");
            }
            report.slots.truncate(MAX_TABS_PER_REPORT);
        }
        if report.current.is_some_and(|index| index >= report.slots.len()) {
            report.current = None;
        }
        if !self.accepts(&report) {
            return None;
        }
        let sequence = self.next_sequence;
        self.next_sequence += 1;
        if report.focused {
            self.focused_key = Some(report.key);
        } else if self.focused_key == Some(report.key) {
            self.focused_key = None;
        }
        let hint = report.moved;
        if let Some(window) = self
            .ui_windows
            .iter_mut()
            .find(|window| window.report.key == report.key)
        {
            window.report = report;
            window.sequence = sequence;
        } else {
            let id = self.allocate_window_id();
            self.ui_windows.push(UiWindow { id, report, sequence });
        }
        Some(self.update(has_ui, now, &[], hint))
    }

    /// Whether the model takes reports of the window with the key at all, which it does not of a window that closes.
    pub fn takes_reports_of(&self, key: u64) -> bool {
        !self
            .ui_windows
            .iter()
            .any(|window| window.report.key == key && window.report.closing)
    }

    /// Whether the model takes the report. A report that names a view twice cannot say where its tab is, so it changes
    /// nothing, and neither does a report of a window that closes, which says nothing more after that.
    fn accepts(&self, report: &Report) -> bool {
        let mut views = HashSet::new();
        report.slots.iter().flatten().all(|id| views.insert(*id)) && self.takes_reports_of(report.key)
    }

    /// The window with the key is gone without a last report, as the page of a test that reported it is: its tabs go
    /// where they would be without it.
    pub fn forget_window(&mut self, key: u64, has_ui: bool, now: u64) -> Vec<Event> {
        let count = self.ui_windows.len();
        self.ui_windows.retain(|window| window.report.key != key);
        if self.ui_windows.len() == count {
            return Vec::new();
        }
        if self.focused_key == Some(key) {
            self.focused_key = None;
        }
        self.update(has_ui, now, &[], None)
    }

    /// A view that extensions see as a tab opened.
    pub fn tab_opened(&mut self, tab_id: u64, is_private: bool, has_ui: bool, now: u64) -> Vec<Event> {
        if self.tabs.contains(&tab_id) {
            return Vec::new();
        }
        self.tabs.push(tab_id);
        if is_private {
            self.private_tabs.insert(tab_id);
        }
        self.update(has_ui, now, &[], None)
    }

    /// A window restore may take longer than the grace period while the UI opens the other tabs.
    /// It either reports the whole window or closes the prepared views without ever showing them.
    pub fn wait_for_window_report(&mut self, tab_id: u64) {
        if let Some(deadline) = self.awaiting_report.get_mut(&tab_id) {
            *deadline = NEVER;
        }
    }

    /// The view of a tab closed.
    pub fn tab_closed(&mut self, tab_id: u64, has_ui: bool, now: u64) -> Vec<Event> {
        // A tab may close before the UI ever reports it.
        if let Some(old) = self.take_replaced_tab(tab_id) {
            self.release_tab_links(old, None);
        }
        if !self.unloaded.contains_key(&tab_id) {
            self.remove_tab_links(tab_id);
        }
        let Some(position) = self.tabs.iter().position(|id| *id == tab_id) else {
            return Vec::new();
        };
        self.tabs.remove(position);
        self.own_windows.remove(&tab_id);
        self.awaiting_report.remove(&tab_id);
        self.update(has_ui, now, &[tab_id], None)
    }

    fn remove_tab_links(&mut self, tab_id: u64) {
        self.remove_openers_involving(|id| id == tab_id);
        self.changed_openers.remove(&tab_id);
        self.remove_from_succession(tab_id);
        self.changed_successors.remove(&tab_id);
    }

    fn remove_openers_involving(&mut self, removed: impl Fn(u64) -> bool) {
        self.openers.retain(|&child, opener| {
            if !removed(child) && !removed(*opener) {
                return true;
            }
            if !self.unloaded.contains_key(opener) {
                self.changed_openers.insert(child);
            }
            false
        });
    }

    pub fn keep_tab_links(&mut self, tab_id: u64) {
        if let Some(placement) = self.placement_of(tab_id) {
            self.unloaded.insert(tab_id, placement.window_id);
            // The opener is hidden until its replacement has a new ID.
            for (&child, &opener) in &self.openers {
                if opener == tab_id {
                    self.changed_openers.insert(child);
                }
            }
        }
    }

    fn pending_links_for_update(&mut self, tab_id: u64) -> Option<&mut PendingTabLinks> {
        if !self.unloaded.is_empty() && self.own_windows.contains_key(&tab_id) {
            return Some(self.pending_tab_links.entry(tab_id).or_default());
        }
        self.pending_tab_links.get_mut(&tab_id)
    }

    fn take_replaced_tab(&mut self, tab_id: u64) -> Option<u64> {
        let links = self.pending_tab_links.remove(&tab_id)?;
        let old = links.replaces?;
        // An explicit clear is effective even when the retained link wasn't visible yet.
        // Leave the other link and links to this tab alone.
        if links.opener_updated {
            self.openers.remove(&old);
        }
        if links.successor_updated {
            self.successors.remove(&old);
        }
        Some(old)
    }

    /// The UI has either loaded the tab again or closed it while it was unloaded. Keep links in
    /// the model throughout so that changes to the other end of a link still take effect.
    pub fn release_tab_links(&mut self, old: u64, replacement: Option<u64>) {
        let Some(&window_id) = self.unloaded.get(&old) else {
            return;
        };
        // A tab that outwaits the UI gets a temporary window of its own.
        // Only a UI report can tell us whether the tab actually moved.
        let reported_placement = |id| {
            self.derived
                .placement_of(id)
                .filter(|_| !self.own_windows.contains_key(&id))
        };
        let new = match replacement.map(|id| (id, reported_placement(id))) {
            Some((id, None)) => {
                self.pending_tab_links.entry(id).or_default().replaces = Some(old);
                return;
            }
            Some((id, Some(placement))) if placement.window_id == window_id => id,
            _ => {
                self.remove_tab_links(old);
                self.unloaded.remove(&old);
                return;
            }
        };
        self.unloaded.remove(&old);
        self.changed_successors.remove(&old);
        if let Some(opener) = self.openers.remove(&old) {
            self.openers.insert(new, opener);
            if !self.unloaded.contains_key(&opener) {
                self.changed_openers.insert(new);
            }
        }
        for (&child, opener) in &mut self.openers {
            if *opener == old {
                *opener = new;
                self.changed_openers.insert(child);
            }
        }
        if let Some(successor) = self.successors.remove(&old) {
            self.set_successor(new, Some(successor));
        }
        self.redirect_predecessors(old, Some(new));
    }

    /// Time passed: a tab that waited long enough for a report becomes a window of its own.
    pub fn tick(&mut self, has_ui: bool, now: u64) -> Vec<Event> {
        self.update(has_ui, now, &[], None)
    }

    /// The time in milliseconds at which a tab that waits for a report becomes a window of its own, if any waits.
    pub fn next_deadline(&self) -> Option<u64> {
        self.awaiting_report
            .values()
            .filter(|deadline| **deadline != NEVER)
            .min()
            .copied()
    }

    /// Where the tab is, as extensions last heard, which a tab that waits for a report keeps.
    pub fn placement_of(&self, tab_id: u64) -> Option<Placement> {
        self.derived
            .placement_of(tab_id)
            .or_else(|| self.announced.get(&tab_id).copied())
    }

    /// Sets or clears the opener, returning whether it changed.
    pub fn set_opener(&mut self, tab_id: u64, opener: Option<u64>) -> bool {
        if let Some(links) = self.pending_links_for_update(tab_id) {
            links.opener_updated = true;
        }
        let previous = self.opener_of(tab_id);
        if let Some(id) = opener {
            self.openers.insert(tab_id, id);
        } else {
            self.openers.remove(&tab_id);
        }
        previous != self.opener_of(tab_id)
    }

    pub fn take_opener_changes(&mut self) -> impl Iterator<Item = u64> {
        self.changed_openers
            .drain()
            .filter(|id| self.announced.contains_key(id) && !self.unloaded.contains_key(id))
    }

    pub fn opener_of(&self, tab_id: u64) -> Option<u64> {
        self.openers
            .get(&tab_id)
            .copied()
            .filter(|id| !self.unloaded.contains_key(id))
    }

    pub fn successor_of(&self, tab_id: u64) -> Option<u64> {
        self.successors
            .get(&tab_id)
            .copied()
            .filter(|id| !self.unloaded.contains_key(id))
    }

    pub fn set_successor(&mut self, tab_id: u64, successor: Option<u64>) {
        if let Some(links) = self.pending_links_for_update(tab_id) {
            links.successor_updated = true;
        }
        let successor = successor.filter(|&id| id != tab_id);
        let previous = match successor {
            Some(id) => self.successors.insert(tab_id, id),
            None => self.successors.remove(&tab_id),
        };
        if previous != successor {
            self.changed_successors.insert(tab_id);
        }
    }

    pub fn take_successor_changes(&mut self) -> impl Iterator<Item = (u64, Option<u64>)> {
        // Only a live view can receive an update, but the UI can still select an unloaded target.
        self.changed_successors
            .drain()
            .filter(|id| !self.unloaded.contains_key(id))
            .map(|id| (id, self.successors.get(&id).copied()))
    }

    /// Link the given tabs before or after a reference tab. With insert, preserve the surrounding
    /// chain by redirecting the reference's predecessors or keeping its original successor at the end.
    pub fn move_in_succession(&mut self, tabs: &[u64], reference: Option<u64>, append: bool, insert: bool) {
        let mut previous = if append { reference } else { None };
        let mut next = match (append, insert) {
            (false, _) => reference,
            (true, false) => None,
            (true, true) => reference.and_then(|id| self.successors.get(&id).copied()),
        };
        for &tab in tabs {
            // The old successor can itself be one of the tabs being inserted.
            if append && Some(tab) == next {
                next = self.successors.get(&tab).copied();
            }
            self.remove_from_succession(tab);
            if let Some(previous) = previous {
                self.set_successor(previous, Some(tab));
            }
            previous = Some(tab);
        }
        if let Some(last) = previous {
            if insert
                && !append
                && let Some(reference) = reference
            {
                self.redirect_predecessors(reference, tabs.first().copied());
            }
            self.set_successor(last, next);
        }
    }

    // Closing a tab or moving it to another window leaves its predecessors pointing to its successor.
    fn remove_from_succession(&mut self, tab_id: u64) {
        let successor = self.successors.remove(&tab_id);
        if successor.is_some() {
            self.changed_successors.insert(tab_id);
        }
        self.redirect_predecessors(tab_id, successor);
    }

    fn redirect_predecessors(&mut self, tab_id: u64, successor: Option<u64>) {
        self.successors.retain(|&id, target| {
            if *target != tab_id {
                return true;
            }
            self.changed_successors.insert(id);
            if let Some(next) = successor
                && next != id
            {
                *target = next;
                return true;
            }
            false
        });
    }

    /// As in Firefox, an active tab is being accessed now.
    pub fn last_accessed(&self, tab_id: u64) -> UnixDateTime {
        self.inactive_since
            .get(&tab_id)
            .copied()
            .unwrap_or_else(UnixDateTime::now)
    }

    pub(super) fn placements(&self) -> &[(u64, Placement)] {
        &self.derived.tabs
    }

    pub fn keep_closed_tab(&mut self, tab_id: u64, url: &[u8], title: &[u8], icon: &[u8]) {
        self.release_closed_tab(tab_id);
        let last_accessed = self.last_accessed(tab_id);
        self.closed_last_accessed.insert(tab_id, last_accessed);

        const MAX_CLOSED_PAGE_BYTES: usize = 4 * 1024 * 1024;
        let remaining = MAX_CLOSED_PAGE_BYTES - self.closed_page_bytes;
        let title = String::from_utf8_lossy(title);
        let title = tabs::bounded_title(&title);
        if url.is_empty() || url.len() + title.len() > remaining {
            return;
        }
        let Ok(url) = str::from_utf8(url) else {
            return;
        };
        let icon = if icon.len() <= remaining - url.len() - title.len() {
            str::from_utf8(icon).unwrap_or_default()
        } else {
            ""
        };
        let page = ClosedPage {
            url: url.to_owned(),
            title: title.to_owned(),
            icon: icon.to_owned(),
        };
        self.closed_page_bytes += page.bytes();
        self.closed_pages.insert(tab_id, page);
    }

    pub fn release_closed_tab(&mut self, tab_id: u64) {
        self.closed_last_accessed.remove(&tab_id);
        if let Some(page) = self.closed_pages.remove(&tab_id) {
            self.closed_page_bytes -= page.bytes();
        }
    }

    pub(super) fn closed_page(&self, tab_id: u64, url: &str) -> Option<&ClosedPage> {
        // A navigation can race the UI saving the tab. Only show details for the saved URL.
        self.closed_pages.get(&tab_id).filter(|page| page.url == url)
    }

    pub fn closed_last_accessed(&self, tab_id: u64) -> Option<UnixDateTime> {
        self.closed_last_accessed.get(&tab_id).copied()
    }

    /// The windows that extensions see, in the order of their IDs.
    pub fn windows(&self) -> &[Window] {
        &self.derived.windows
    }

    /// The windows that an extension sees, which are those that are not private unless it runs in private windows. Of
    /// those, the one that had the focus last is the last focused one.
    pub fn windows_for(&self, private_browsing_allowed: bool) -> Vec<Window> {
        let mut windows = self.derived.windows.clone();
        if private_browsing_allowed {
            return windows;
        }
        windows.retain(|window| !window.is_private);
        let last_focused = self
            .focus_order
            .iter()
            .copied()
            .find(|id| windows.iter().any(|window| window.id == *id))
            .or_else(|| windows.first().map(|window| window.id));
        for window in &mut windows {
            window.is_last_focused = last_focused == Some(window.id);
        }
        windows
    }

    /// Whether the event is of a private tab or window. One of focus is private if the window that has it is.
    pub fn is_private_event(&self, event: &Event) -> bool {
        match *event {
            Event::WindowCreated(id)
            | Event::WindowBoundsChanged(id)
            | Event::WindowRemoved(id)
            | Event::FocusChanged(Some(id)) => self.private_windows.contains(&id),
            Event::FocusChanged(None) => false,
            Event::TabCreated(tab_id)
            | Event::TabRemoved { tab_id, .. }
            | Event::TabDetached { tab_id, .. }
            | Event::TabAttached { tab_id, .. }
            | Event::TabMoved { tab_id, .. }
            | Event::TabActivated { tab_id, .. } => self.private_tabs.contains(&tab_id),
        }
    }

    /// The window that extensions see that the UI names with the key.
    /// Makes the index of each move, which counts the tabs that extensions see, a position in the tab strip of the UI,
    /// which counts the tabs that show no page too, as the strips of the last reports are after the moves before it.
    pub fn to_strip_positions(&self, moves: &mut [super::tabs::TabMove]) {
        // NB: The planner counts the tabs that extensions see in each window, in their order, which has a tab that waits
        //     for a report too. So each move goes before the next of those tabs that the strip of the UI has, or to its
        //     end. A tab that a newer report of another window holds left this strip, so it is not in it.
        let holders = self.holders();
        let mut visible: HashMap<u64, Vec<u64>> = HashMap::new();
        let mut placements: Vec<(u64, Placement)> = self
            .derived
            .tabs
            .iter()
            .map(|(id, placement)| (*id, *placement))
            .collect();
        placements.sort_by_key(|(_, placement)| (placement.window_id, placement.index));
        for (id, placement) in placements {
            visible.entry(placement.window_id).or_default().push(id);
        }
        let mut strips: HashMap<u64, (u64, Vec<Option<u64>>)> = HashMap::new();
        for step in moves {
            for key in [step.from_key, step.to_key] {
                if let Some(window) = self.ui_windows.iter().find(|window| window.report.key == key) {
                    strips.entry(key).or_insert_with(|| {
                        let mut slots = window.report.slots.clone();
                        slots.retain(|slot| {
                            slot.is_none_or(|id| holders.get(&id).is_none_or(|(holder, _)| *holder == window.id))
                        });
                        (window.id, slots)
                    });
                }
            }
            if let Some((window_id, strip)) = strips.get_mut(&step.from_key) {
                strip.retain(|slot| *slot != Some(step.tab_id));
                if let Some(order) = visible.get_mut(window_id) {
                    order.retain(|id| *id != step.tab_id);
                }
            }
            let Some((window_id, strip)) = strips.get_mut(&step.to_key) else {
                continue;
            };
            let order = visible.entry(*window_id).or_default();
            let index = usize::try_from(step.index).unwrap_or(usize::MAX).min(order.len());
            order.insert(index, step.tab_id);
            let position = order[index + 1..]
                .iter()
                .find_map(|id| strip.iter().position(|slot| *slot == Some(*id)))
                .unwrap_or(strip.len());
            strip.insert(position, Some(step.tab_id));
            step.index = u32::try_from(position).unwrap_or(u32::MAX);
        }
    }

    /// The UI can restore an empty window's session values before it adds the first tab.
    /// The window already has its ID then, though an extension has not seen it yet.
    pub(super) fn reported_window_id(&self, key: u64) -> Option<u64> {
        self.ui_windows
            .iter()
            .find(|window| window.report.key == key)
            .map(|window| window.id)
    }

    pub fn window_with_key(&self, key: u64) -> Option<&Window> {
        self.derived.windows.iter().find(|window| window.key == Some(key))
    }

    pub fn last_focused_window_in(&self, private_browsing_allowed: bool, owns: impl Fn(u64) -> bool) -> Option<u64> {
        self.focus_order
            .iter()
            .copied()
            .chain(self.windows().iter().map(|window| window.id))
            .filter(|id| private_browsing_allowed || !self.private_windows.contains(id))
            .find(|id| self.key_of(*id).is_some_and(&owns))
    }

    /// The UI's name for the window with the ID, if the UI reported it.
    pub fn key_of(&self, window_id: u64) -> Option<u64> {
        self.ui_windows
            .iter()
            .find(|window| window.id == window_id)
            .map(|window| window.report.key)
    }

    /// The window of the UI that holds each view, which for a view in two reports is the window that told of it last.
    fn holders(&self) -> HashMap<u64, (u64, u64)> {
        let mut holders: HashMap<u64, (u64, u64)> = HashMap::new();
        for window in &self.ui_windows {
            for id in window.report.slots.iter().flatten() {
                let holder = holders.entry(*id).or_insert((window.id, window.sequence));
                if window.sequence > holder.1 {
                    *holder = (window.id, window.sequence);
                }
            }
        }
        holders
    }

    fn update(&mut self, has_ui: bool, now: u64, closed: &[u64], hint: Option<u64>) -> Vec<Event> {
        // NB: A tab that some report holds is in that window, and the others are windows of their own once they waited
        //     for a report long enough. Without a UI, only a tab that left a window that is still open waits, as only
        //     the tests report windows then, and for as long as it takes, as the tab waits for a later report of the
        //     test. Any other tab is a window of its own at once.
        // NB: What the last update told of private tabs and windows was told, so only those that are still there stay.
        let tabs = &self.tabs;
        self.private_tabs.retain(|id| tabs.contains(id) || closed.contains(id));
        let holders = self.holders();
        let unplaced: Vec<u64> = self
            .tabs
            .iter()
            .copied()
            .filter(|id| !holders.contains_key(id))
            .collect();
        self.own_windows.retain(|id, _| unplaced.contains(id));
        self.awaiting_report.retain(|id, _| unplaced.contains(id));
        for id in unplaced {
            if self.own_windows.contains_key(&id) {
                continue;
            }
            let deadline = if has_ui {
                *self
                    .awaiting_report
                    .entry(id)
                    .or_insert(now + UNREPORTED_TAB_GRACE_PERIOD_MS)
            } else if self.left_open_window(id) {
                NEVER
            } else {
                now
            };
            if deadline <= now {
                self.awaiting_report.remove(&id);
                let window_id = self.allocate_window_id();
                self.own_windows.insert(id, window_id);
            } else {
                self.awaiting_report.insert(id, deadline);
            }
        }

        let derived = self.derive(&holders);
        let old = &self.derived;
        self.private_windows
            .retain(|id| old.has_window(*id) || derived.has_window(*id));
        self.private_windows.extend(
            derived
                .windows
                .iter()
                .filter(|window| window.is_private)
                .map(|window| window.id),
        );
        let events = self.difference(&derived, closed, hint);
        // Detaching either tab from its window breaks the relationship, even if the tab later moves back.
        if !self.openers.is_empty() || !self.successors.is_empty() {
            let detached: HashSet<_> = events
                .iter()
                .filter_map(|event| match event {
                    Event::TabDetached { tab_id, .. } => Some(*tab_id),
                    _ => None,
                })
                .collect();
            if !detached.is_empty() {
                self.remove_openers_involving(|id| detached.contains(&id));
                for tab_id in detached {
                    self.remove_from_succession(tab_id);
                }
            }
        }
        for (id, placement) in &derived.tabs {
            self.announced.insert(*id, *placement);
            if placement.active {
                self.inactive_since.remove(id);
            } else {
                self.inactive_since.entry(*id).or_insert_with(UnixDateTime::now);
            }
        }
        for id in closed {
            self.announced.remove(id);
            self.inactive_since.remove(id);
        }
        self.announced_active
            .retain(|window_id, _| derived.has_window(*window_id));
        for event in &events {
            if let Event::TabActivated { tab_id, window_id, .. } = event {
                self.announced_active.insert(*window_id, *tab_id);
            }
        }
        // NB: A window that closed is gone once no tab is in it any more.
        self.ui_windows
            .retain(|window| !window.report.closing || derived.has_window(window.id));
        if self
            .focused_key
            .is_some_and(|key| !self.ui_windows.iter().any(|window| window.report.key == key))
        {
            self.focused_key = None;
        }
        self.derived = derived;
        for event in &events {
            if let Event::TabCreated(tab_id) | Event::TabAttached { tab_id, .. } = event
                && holders.contains_key(tab_id)
                && let Some(old) = self.take_replaced_tab(*tab_id)
            {
                self.release_tab_links(old, Some(*tab_id));
                // A new tab already includes its own opener in tabs.onCreated.
                if matches!(event, Event::TabCreated(_)) {
                    self.changed_openers.remove(tab_id);
                }
            }
        }
        events
    }

    /// Whether extensions last heard that the tab is in a window of the UI that does not close.
    fn left_open_window(&self, tab_id: u64) -> bool {
        self.announced.get(&tab_id).is_some_and(|placement| {
            self.ui_windows
                .iter()
                .any(|window| window.id == placement.window_id && !window.report.closing)
        })
    }

    fn derive(&mut self, holders: &HashMap<u64, (u64, u64)>) -> Derived {
        let mut derived = Derived::default();
        let live: HashSet<u64> = self.tabs.iter().copied().collect();
        let waiting: HashSet<u64> = self
            .tabs
            .iter()
            .copied()
            .filter(|id| !self.own_windows.contains_key(id) && !holders.contains_key(id))
            .collect();
        for window in &self.ui_windows {
            // The tabs of the window in order, and whether each is the one that the window shows.
            let mut order: Vec<(u64, bool)> = window
                .report
                .slots
                .iter()
                .enumerate()
                .filter_map(|(slot, view)| Some(((*view)?, window.report.current == Some(slot))))
                .filter(|(id, _)| live.contains(id) && holders.get(id).map(|holder| holder.0) == Some(window.id))
                .collect();
            // NB: A tab that waits for its next report stays in its place among the others, right after the tab that
            //     was before it, and is not the one that the window shows.
            let previous: Vec<u64> = self
                .derived
                .tabs
                .iter()
                .filter(|(_, placement)| placement.window_id == window.id)
                .map(|(id, _)| *id)
                .collect();
            for (position, id) in previous.iter().enumerate() {
                if !waiting.contains(id) {
                    continue;
                }
                let after = previous[..position]
                    .iter()
                    .rev()
                    .find_map(|before| order.iter().position(|(placed, _)| placed == before));
                order.insert(after.map_or(0, |after| after + 1), (*id, false));
            }
            for (index, (id, active)) in order.into_iter().enumerate() {
                derived.tabs.push((
                    id,
                    Placement {
                        window_id: window.id,
                        index: u32::try_from(index).unwrap_or(u32::MAX),
                        active,
                    },
                ));
            }
        }
        for id in &self.tabs {
            if let Some(window_id) = self.own_windows.get(id) {
                derived.tabs.push((
                    *id,
                    Placement {
                        window_id: *window_id,
                        index: 0,
                        active: true,
                    },
                ));
            }
        }

        // NB: A window that a tab left on its way to another window, or on its way out, is there until the tab is.
        let mut occupied: HashSet<u64> = derived.tabs.iter().map(|(_, placement)| placement.window_id).collect();
        occupied.extend(
            self.tabs
                .iter()
                .filter(|id| !self.own_windows.contains_key(id) && !holders.contains_key(id))
                .filter_map(|id| self.announced.get(id).map(|placement| placement.window_id)),
        );
        for window in &self.ui_windows {
            if !occupied.contains(&window.id) {
                continue;
            }
            derived.windows.push(Window {
                id: window.id,
                key: Some(window.report.key),
                state: window.report.state,
                is_popup: window.report.is_popup,
                title_preface: window.report.title_preface.clone(),
                bounds: window.report.bounds,
                is_private: window.report.is_private,
                ..Window::default()
            });
        }
        for (tab_id, window_id) in &self.own_windows {
            derived.windows.push(Window {
                id: *window_id,
                is_private: self.private_tabs.contains(tab_id),
                ..Window::default()
            });
        }
        derived.windows.sort_by_key(|window| window.id);
        derived
            .tabs
            .sort_by_key(|(_, placement)| (placement.window_id, placement.index));

        derived.focused = self
            .focused_key
            .and_then(|key| self.ui_windows.iter().find(|window| window.report.key == key))
            .map(|window| window.id)
            .filter(|id| derived.has_window(*id));

        // NB: Of the windows that never had the focus, the one that opened first stands in for the window that had it
        //     last, as without a UI no window ever has the focus, and the tab that opened first acts as the current
        //     one then.
        self.focus_order.retain(|id| derived.has_window(*id));
        if let Some(focused) = derived.focused {
            self.focus_order.retain(|id| *id != focused);
            self.focus_order.insert(0, focused);
        }
        let last_focused = self
            .focus_order
            .first()
            .copied()
            .or_else(|| derived.windows.first().map(|window| window.id));
        for window in &mut derived.windows {
            window.focused = derived.focused == Some(window.id);
            window.is_last_focused = last_focused == Some(window.id);
        }
        derived
    }

    fn difference(&self, new: &Derived, closed: &[u64], hint: Option<u64>) -> Vec<Event> {
        let old = &self.derived;
        let mut events = Vec::new();
        for window in &new.windows {
            match old.windows.iter().find(|previous| previous.id == window.id) {
                None => events.push(Event::WindowCreated(window.id)),
                Some(previous) if previous.bounds != window.bounds => {
                    events.push(Event::WindowBoundsChanged(window.id));
                }
                _ => {}
            }
        }
        for (id, _) in &new.tabs {
            if !self.announced.contains_key(id) {
                events.push(Event::TabCreated(*id));
            }
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/onRemoved
        for id in closed {
            if let Some(placement) = self.announced.get(id) {
                let is_window_closing = self
                    .ui_windows
                    .iter()
                    .any(|window| window.id == placement.window_id && window.report.closing);
                events.push(Event::TabRemoved {
                    tab_id: *id,
                    window_id: placement.window_id,
                    is_window_closing,
                });
            }
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/onDetached
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/onAttached
        for (id, placement) in &new.tabs {
            let Some(announced) = self.announced.get(id) else {
                continue;
            };
            if announced.window_id != placement.window_id {
                events.push(Event::TabDetached {
                    tab_id: *id,
                    old_window_id: announced.window_id,
                    old_position: announced.index,
                });
                events.push(Event::TabAttached {
                    tab_id: *id,
                    new_window_id: placement.window_id,
                    new_position: placement.index,
                });
            }
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/onMoved
        // NB: A tab moved if its order among the other tabs that stayed in its window changed. The tab that the report
        //     names as moved did. Of the others, the most that kept their order did not, so that a move tells of the
        //     tab that moved only, and not of those that it pushed aside. Without a name, [A, B] to [B, A] tells that A
        //     moved, whichever tab did.
        // NB: The tabs of the derivation are in the order of their windows, so the tabs that stayed in each window are
        //     together.
        let mut stayed_by_window: Vec<(u64, Vec<StayedTab>)> = Vec::new();
        for (id, placement) in &new.tabs {
            let Some(announced) = self
                .announced
                .get(id)
                .filter(|announced| announced.window_id == placement.window_id)
            else {
                continue;
            };
            let entry = (*id, announced.index, placement.index);
            match stayed_by_window.last_mut() {
                Some((window_id, stayed)) if *window_id == placement.window_id => stayed.push(entry),
                _ => stayed_by_window.push((placement.window_id, vec![entry])),
            }
        }
        for (window_id, stayed) in &stayed_by_window {
            let named = hint.filter(|id| stayed.iter().any(|(stayed_id, _, _)| stayed_id == id));
            let others: Vec<&StayedTab> = stayed.iter().filter(|(id, _, _)| Some(*id) != named).collect();
            // NB: Most reports change no order, which needs no search for the tabs that kept it.
            let in_order = others.windows(2).all(|pair| pair[0].1 < pair[1].1);
            let kept: HashSet<usize> = if in_order {
                (0..others.len()).collect()
            } else {
                longest_increasing(&others.iter().map(|(_, from, _)| *from).collect::<Vec<_>>())
                    .into_iter()
                    .collect()
            };
            for (position, (id, from, to)) in others.iter().enumerate() {
                if !kept.contains(&position) {
                    events.push(Event::TabMoved {
                        tab_id: *id,
                        window_id: *window_id,
                        from_index: *from,
                        to_index: *to,
                    });
                }
            }
            if let Some((id, from, to)) = named.and_then(|named| stayed.iter().find(|(id, _, _)| *id == named))
                && from != to
            {
                events.push(Event::TabMoved {
                    tab_id: *id,
                    window_id: *window_id,
                    from_index: *from,
                    to_index: *to,
                });
            }
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/onActivated
        for window in &new.windows {
            let Some(active) = new.active_tab_of(window.id) else {
                continue;
            };
            let previous = self.announced_active.get(&window.id).copied();
            if previous == Some(active) {
                continue;
            }
            events.push(Event::TabActivated {
                tab_id: active,
                previous_tab_id: previous.filter(|id| self.tabs.contains(id)),
                window_id: window.id,
            });
        }
        for window in &old.windows {
            if !new.has_window(window.id) {
                events.push(Event::WindowRemoved(window.id));
            }
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/windows/onFocusChanged
        if old.focused != new.focused {
            events.push(Event::FocusChanged(new.focused));
        }
        events
    }
}

/// A tab that stayed in its window, with its index before and after a change.
type StayedTab = (u64, u32, u32);

/// The positions of the longest increasing run, not necessarily contiguous, of the values, the earliest of them where
/// runs are as long.
fn longest_increasing(values: &[u32]) -> Vec<usize> {
    // The length of the longest run that ends at each position, and the position before it in that run.
    let mut lengths = vec![1usize; values.len()];
    let mut previous = vec![usize::MAX; values.len()];
    for i in 0..values.len() {
        for j in 0..i {
            if values[j] < values[i] && lengths[j] + 1 > lengths[i] {
                lengths[i] = lengths[j] + 1;
                previous[i] = j;
            }
        }
    }
    let Some(mut position) = (0..values.len()).max_by_key(|i| (lengths[*i], usize::MAX - *i)) else {
        return Vec::new();
    };
    let mut run = vec![position];
    while previous[position] != usize::MAX {
        position = previous[position];
        run.push(position);
    }
    run
}

#[cfg(test)]
mod tests {
    use super::super::tabs::TabMove;
    use super::*;

    fn report(key: u64, slots: &[u64], current: Option<usize>, focused: bool) -> Report {
        Report {
            key,
            focused,
            slots: slots.iter().map(|id| Some(*id)).collect(),
            current,
            ..Report::default()
        }
    }

    /// A model with a UI that has window 1 (key 10) with tabs 1 and 2, of which 1 is current, and the focus.
    fn model_with_window() -> WindowModel {
        let mut model = WindowModel::new();
        model.tab_opened(1, false, true, 0);
        model.tab_opened(2, false, true, 0);
        model.report(report(10, &[1, 2], Some(0), true), true, 0).unwrap();
        model
    }

    #[test]
    fn unloaded_tabs_keep_links_to_each_other_when_reloaded_in_reverse_order() {
        let mut model = model_with_window();
        model.tab_opened(3, false, true, 0);
        model.report(report(10, &[1, 2, 3], Some(0), true), true, 0).unwrap();
        model.set_opener(2, Some(1));
        model.set_opener(3, Some(2));
        model.move_in_succession(&[1, 2, 3], None, false, false);
        model.set_successor(3, Some(1));
        model.take_successor_changes().for_each(drop);
        for id in [2, 3] {
            model.keep_tab_links(id);
            model.tab_closed(id, true, 0);
        }
        // The UI can still select the unloaded successor. Extensions can't use its old ID.
        assert_eq!(model.successor_of(1), None);
        assert_eq!(model.take_successor_changes().count(), 0);

        model.tab_opened(4, false, true, 0);
        model.release_tab_links(3, Some(4));
        model.report(report(10, &[1, 4], Some(1), true), true, 0).unwrap();
        assert_eq!(model.opener_of(4), None);
        assert_eq!(model.take_opener_changes().count(), 0);
        assert_eq!(model.successor_of(4), Some(1));
        assert_eq!(model.take_successor_changes().collect::<Vec<_>>(), [(4, Some(1))]);

        model.tab_opened(5, false, true, 0);
        model.release_tab_links(2, Some(5));
        model.report(report(10, &[1, 5, 4], Some(1), true), true, 0).unwrap();
        assert_eq!(model.opener_of(5), Some(1));
        assert_eq!(model.opener_of(4), Some(5));
        assert_eq!(model.take_opener_changes().collect::<Vec<_>>(), [4]);
        let changes: HashMap<_, _> = model.take_successor_changes().collect();
        assert_eq!(changes, HashMap::from([(1, Some(5)), (5, Some(4))]));
    }

    #[test]
    fn reloading_does_not_restore_removed_links() {
        let mut model = model_with_window();
        model.set_opener(1, Some(2));
        model.set_successor(1, Some(2));
        model.set_successor(2, Some(1));
        model.keep_tab_links(2);
        model.set_opener(1, None);
        model.set_successor(1, None);
        // The UI may replace the view before the old one closes.
        model.tab_opened(3, false, true, 0);
        model.report(report(10, &[1, 3], Some(0), true), true, 0).unwrap();
        model.release_tab_links(2, Some(3));
        model.tab_closed(2, true, 0);
        assert_eq!(model.opener_of(1), None);
        assert_eq!(model.successor_of(1), None);
        assert_eq!(model.successor_of(3), Some(1));
    }

    #[test]
    fn a_temporary_window_does_not_decide_whether_to_restore_links() {
        for release_before_tick in [true, false] {
            let mut model = model_with_window();
            model.set_opener(2, Some(1));
            model.set_successor(1, Some(2));
            model.keep_tab_links(2);
            model.tab_closed(2, true, 0);
            model.tab_opened(3, false, true, 0);
            if release_before_tick {
                model.release_tab_links(2, Some(3));
            }
            model.tick(true, UNREPORTED_TAB_GRACE_PERIOD_MS);
            if !release_before_tick {
                model.release_tab_links(2, Some(3));
            }
            assert_ne!(model.placement_of(3).unwrap().window_id, 1);
            assert_eq!(model.opener_of(3), None);
            assert_eq!(model.successor_of(1), None);

            model.report(report(10, &[1, 3], Some(1), true), true, 2000).unwrap();
            assert_eq!(model.opener_of(3), Some(1));
            assert_eq!(model.take_opener_changes().collect::<Vec<_>>(), [3]);
            assert_eq!(model.successor_of(1), Some(3));
        }
    }

    #[test]
    fn a_late_window_report_keeps_explicit_updates_to_the_replacement_tab() {
        for release_first in [true, false] {
            for (clear_opener, clear_successor) in [(true, false), (false, true), (true, true), (false, false)] {
                let mut model = model_with_window();
                model.set_opener(2, Some(1));
                model.set_successor(1, Some(2));
                model.set_successor(2, Some(1));
                model.take_successor_changes().for_each(drop);
                model.keep_tab_links(2);
                model.tab_closed(2, true, 0);
                model.tab_opened(3, false, true, 0);
                if release_first {
                    model.release_tab_links(2, Some(3));
                }
                model.tick(true, UNREPORTED_TAB_GRACE_PERIOD_MS);

                // tabs.onCreated announced the replacement in a window of its own.
                if clear_opener {
                    assert!(!model.set_opener(3, None));
                }
                if clear_successor {
                    model.set_successor(3, None);
                }
                assert_eq!(model.take_successor_changes().count(), 0);

                if !release_first {
                    model.release_tab_links(2, Some(3));
                }
                model.report(report(10, &[1, 3], Some(1), true), true, 2000).unwrap();
                assert_eq!(model.opener_of(3), (!clear_opener).then_some(1));
                assert!(model.take_opener_changes().eq((!clear_opener).then_some(3)));
                assert_eq!(model.successor_of(3), (!clear_successor).then_some(1));
                assert_eq!(model.successor_of(1), Some(3));
                let changes = model.take_successor_changes().collect::<HashMap<_, _>>();
                assert_eq!(changes.get(&1), Some(&Some(3)));
                assert_eq!(changes.get(&3), (!clear_successor).then_some(&Some(1)));
            }
        }
    }

    #[test]
    fn closing_a_replacement_before_its_first_report_clears_the_successor() {
        let mut model = model_with_window();
        model.set_successor(1, Some(2));
        model.take_successor_changes().for_each(drop);
        model.keep_tab_links(2);
        model.tab_closed(2, true, 0);
        model.tab_opened(3, false, true, 0);
        model.release_tab_links(2, Some(3));
        model.tab_closed(3, true, 0);
        assert_eq!(model.take_successor_changes().collect::<Vec<_>>(), [(1, None)]);
    }

    #[test]
    fn closing_or_moving_an_unloaded_tab_redirects_its_predecessors() {
        for replacement in [None, Some(4)] {
            let mut model = model_with_window();
            model.tab_opened(3, false, true, 0);
            model.report(report(10, &[1, 2, 3], Some(0), true), true, 0).unwrap();
            model.set_opener(1, Some(2));
            model.move_in_succession(&[1, 2, 3], None, false, false);
            model.keep_tab_links(2);
            model.tab_closed(2, true, 0);
            assert_eq!(model.take_opener_changes().collect::<Vec<_>>(), [1]);
            if let Some(id) = replacement {
                model.tab_opened(id, false, true, 0);
            }
            model.release_tab_links(2, replacement);
            if let Some(id) = replacement {
                model.report(report(20, &[id], Some(0), true), true, 0).unwrap();
                assert_eq!(model.successor_of(id), None);
            }
            assert_eq!(model.opener_of(1), None);
            assert_eq!(model.take_opener_changes().count(), 0);
            assert_eq!(model.successor_of(1), Some(3));
        }
    }

    #[test]
    fn a_private_window_and_its_events_are_private() {
        let mut model = model_with_window();
        model.tab_opened(3, true, true, 0);
        let events = model
            .report(
                Report {
                    is_private: true,
                    ..report(20, &[3], Some(0), true)
                },
                true,
                0,
            )
            .unwrap();
        assert!(!events.is_empty());
        assert!(events.iter().all(|event| model.is_private_event(event)));
        assert!(model.windows()[1].is_private && model.windows()[1].focused);
        // NB: For an extension that does not run in private windows, the window that had the focus last is the other.
        let outside = model.windows_for(false);
        assert_eq!(outside.len(), 1);
        assert!(outside[0].is_last_focused && !outside[0].focused);
        assert_eq!(model.windows_for(true).len(), 2);
        assert!(!model.is_private_event(&Event::TabCreated(1)));
        // NB: The private window is gone with its tab, which only extensions that run in private windows hear of.
        let closed = model.tab_closed(3, true, 0);
        assert!(closed.contains(&Event::WindowRemoved(2)));
        assert!(
            closed
                .iter()
                .all(|event| matches!(event, Event::FocusChanged(_)) || model.is_private_event(event))
        );
    }

    #[test]
    fn parallel_test_uis_keep_their_own_last_focused_window() {
        let mut model = model_with_window();
        model.tab_opened(3, false, true, 0);
        model.report(report(20, &[3], Some(0), true), true, 0).unwrap();
        model.tab_opened(4, false, true, 0);
        model.report(report(30, &[4], Some(0), true), true, 0).unwrap();
        let first_ui = |key| matches!(key, 10 | 20);
        assert_eq!(model.last_focused_window_in(false, first_ui), Some(2));
        assert_eq!(model.last_focused_window_in(false, |key| key == 30), Some(3));
        model.forget_window(20, true, 0);
        assert_eq!(model.last_focused_window_in(false, first_ui), Some(1));
        assert_eq!(model.last_focused_window_in(false, |key| key == 20), None);
    }

    #[test]
    fn a_window_appears_with_its_tabs_and_the_focus() {
        let mut model = WindowModel::new();
        assert!(model.tab_opened(1, false, true, 0).is_empty());
        assert!(model.tab_opened(2, false, true, 0).is_empty());
        assert_eq!(model.next_deadline(), Some(UNREPORTED_TAB_GRACE_PERIOD_MS));
        assert_eq!(
            model.report(report(10, &[1, 2], Some(0), true), true, 5).unwrap(),
            [
                Event::WindowCreated(1),
                Event::TabCreated(1),
                Event::TabCreated(2),
                Event::TabActivated {
                    tab_id: 1,
                    previous_tab_id: None,
                    window_id: 1
                },
                Event::FocusChanged(Some(1)),
            ]
        );
        assert_eq!(model.next_deadline(), None);
        assert_eq!(
            model.placement_of(2),
            Some(Placement {
                window_id: 1,
                index: 1,
                active: false
            })
        );
        assert!(model.windows()[0].focused && model.windows()[0].is_last_focused);
        assert_eq!(model.key_of(1), Some(10));
    }

    #[test]
    fn a_new_foreground_tab_is_created_then_activated() {
        let mut model = model_with_window();
        // NB: The UI may report the tab before the Hub knows that its view is a tab, or after.
        assert!(
            model
                .report(report(10, &[1, 2, 3], Some(2), true), true, 0)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            model.tab_opened(3, false, true, 0),
            [
                Event::TabCreated(3),
                Event::TabActivated {
                    tab_id: 3,
                    previous_tab_id: Some(1),
                    window_id: 1
                },
            ]
        );
        assert!(model.tab_opened(4, false, true, 0).is_empty());
        assert_eq!(
            model.report(report(10, &[1, 2, 3, 4], Some(3), true), true, 0).unwrap(),
            [
                Event::TabCreated(4),
                Event::TabActivated {
                    tab_id: 4,
                    previous_tab_id: Some(3),
                    window_id: 1
                },
            ]
        );
    }

    #[test]
    fn a_tab_being_restored_waits_for_its_window_or_closes_unannounced() {
        let mut model = model_with_window();
        for id in [3, 4] {
            assert!(model.tab_opened(id, false, true, 0).is_empty());
            model.wait_for_window_report(id);
        }
        assert_eq!(model.next_deadline(), None);
        let now = UNREPORTED_TAB_GRACE_PERIOD_MS * 2;
        assert!(model.tick(true, now).is_empty());
        assert!(model.tab_closed(3, true, now).is_empty());
        let events = model.report(report(20, &[4], Some(0), false), true, now).unwrap();
        assert!(events.contains(&Event::TabCreated(4)));
        assert_eq!(model.placement_of(4).unwrap().window_id, 2);
        assert_eq!(model.next_deadline(), None);
    }

    #[test]
    fn a_tab_that_no_report_holds_is_a_window_of_its_own() {
        // NB: Without a UI, at once.
        let mut model = WindowModel::new();
        assert_eq!(
            model.tab_opened(1, false, false, 0),
            [
                Event::WindowCreated(1),
                Event::TabCreated(1),
                Event::TabActivated {
                    tab_id: 1,
                    previous_tab_id: None,
                    window_id: 1
                },
            ]
        );
        assert!(model.windows()[0].is_last_focused && !model.windows()[0].focused);

        // NB: With a UI, once it waited for a report long enough.
        let mut model = model_with_window();
        assert!(model.tab_opened(3, false, true, 100).is_empty());
        assert!(model.tick(true, 100 + UNREPORTED_TAB_GRACE_PERIOD_MS - 1).is_empty());
        assert_eq!(
            model.tick(true, 100 + UNREPORTED_TAB_GRACE_PERIOD_MS),
            [
                Event::WindowCreated(2),
                Event::TabCreated(3),
                Event::TabActivated {
                    tab_id: 3,
                    previous_tab_id: None,
                    window_id: 2
                },
            ]
        );
        // NB: The window that has the focus stays the last focused one.
        assert!(model.windows()[0].is_last_focused && !model.windows()[1].is_last_focused);
        assert_eq!(model.key_of(2), None);
    }

    #[test]
    fn a_tab_moves_between_windows_and_becomes_current_there() {
        let mut model = model_with_window();
        model.tab_opened(3, false, true, 0);
        model.report(report(20, &[3], Some(0), false), true, 0).unwrap();
        // NB: The tab leaves the first window before it is in the second, and keeps its place in the first in between.
        assert!(
            model
                .report(report(10, &[1], Some(0), true), true, 0)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            model.placement_of(2),
            Some(Placement {
                window_id: 1,
                index: 1,
                active: false
            })
        );
        assert_eq!(
            model.report(report(20, &[3, 2], Some(1), false), true, 0).unwrap(),
            [
                Event::TabDetached {
                    tab_id: 2,
                    old_window_id: 1,
                    old_position: 1
                },
                Event::TabAttached {
                    tab_id: 2,
                    new_window_id: 2,
                    new_position: 1
                },
                Event::TabActivated {
                    tab_id: 2,
                    previous_tab_id: Some(3),
                    window_id: 2
                },
            ]
        );
    }

    #[test]
    fn a_tab_that_waits_keeps_its_place_in_the_order_of_its_window() {
        let mut model = model_with_window();
        assert_eq!(
            model.report(report(10, &[2], Some(0), true), true, 0).unwrap(),
            [Event::TabActivated {
                tab_id: 2,
                previous_tab_id: Some(1),
                window_id: 1
            }]
        );
        assert_eq!(
            model.placement_of(1),
            Some(Placement {
                window_id: 1,
                index: 0,
                active: false
            })
        );
        assert_eq!(
            model.placement_of(2),
            Some(Placement {
                window_id: 1,
                index: 1,
                active: true
            })
        );
    }

    #[test]
    fn a_tab_that_leaves_and_comes_back_to_its_place_moves_no_tab() {
        let mut model = model_with_window();
        model.tab_opened(3, false, true, 0);
        model.report(report(10, &[1, 2, 3], Some(1), true), true, 0).unwrap();
        assert!(
            model
                .report(report(10, &[2, 3], Some(0), true), true, 0)
                .unwrap()
                .is_empty()
        );
        assert!(
            model
                .report(report(10, &[1, 2, 3], Some(1), true), true, 0)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn the_last_tab_that_leaves_a_window_takes_the_window_with_it() {
        let mut model = model_with_window();
        model.tab_opened(3, false, true, 0);
        model.report(report(20, &[3], Some(0), false), true, 0).unwrap();
        assert!(model.report(report(20, &[], None, false), true, 0).unwrap().is_empty());
        assert_eq!(
            model.report(report(10, &[1, 2, 3], Some(0), true), true, 0).unwrap(),
            [
                Event::TabDetached {
                    tab_id: 3,
                    old_window_id: 2,
                    old_position: 0
                },
                Event::TabAttached {
                    tab_id: 3,
                    new_window_id: 1,
                    new_position: 2
                },
                Event::WindowRemoved(2),
            ]
        );
    }

    #[test]
    fn a_reorder_tells_of_the_tab_that_moved() {
        let mut model = model_with_window();
        let moved = |model: &mut WindowModel, slots: &[u64], hint: Option<u64>| {
            model
                .report(
                    Report {
                        moved: hint,
                        ..report(10, slots, Some(slots.iter().position(|id| *id == 1).unwrap()), true)
                    },
                    true,
                    0,
                )
                .unwrap()
        };
        let event = |tab_id, from_index, to_index| Event::TabMoved {
            tab_id,
            window_id: 1,
            from_index,
            to_index,
        };
        assert_eq!(moved(&mut model, &[2, 1], Some(2)), [event(2, 1, 0)]);
        assert_eq!(moved(&mut model, &[1, 2], Some(2)), [event(2, 0, 1)]);
        assert_eq!(moved(&mut model, &[2, 1], Some(1)), [event(1, 0, 1)]);
        assert_eq!(moved(&mut model, &[1, 2], Some(1)), [event(1, 1, 0)]);
        // NB: Without the name of the tab that moved, the order cannot tell which one did.
        assert_eq!(moved(&mut model, &[2, 1], None), [event(1, 0, 1)]);
        assert_eq!(moved(&mut model, &[1, 2], None), [event(2, 0, 1)]);

        model.tab_opened(3, false, true, 0);
        model.tab_opened(4, false, true, 0);
        moved(&mut model, &[1, 2, 3, 4], None);
        assert_eq!(moved(&mut model, &[4, 1, 2, 3], None), [event(4, 3, 0)]);
        // NB: A tab that closed moves no other tab.
        assert!(
            model
                .tab_closed(2, true, 0)
                .iter()
                .all(|event| !matches!(event, Event::TabMoved { .. }))
        );
        assert!(moved(&mut model, &[4, 1, 3], None).is_empty());
    }

    #[test]
    fn a_window_that_closes_before_its_tabs_tells_them_so() {
        let mut model = model_with_window();
        assert!(
            model
                .report(
                    Report {
                        closing: true,
                        ..report(10, &[1, 2], Some(0), true)
                    },
                    true,
                    0
                )
                .unwrap()
                .is_empty()
        );
        assert!(model.report(report(10, &[2], Some(0), true), true, 0).is_none());
        assert_eq!(
            model.tab_closed(2, true, 0),
            [Event::TabRemoved {
                tab_id: 2,
                window_id: 1,
                is_window_closing: true
            }]
        );
        assert_eq!(
            model.tab_closed(1, true, 0),
            [
                Event::TabRemoved {
                    tab_id: 1,
                    window_id: 1,
                    is_window_closing: true
                },
                Event::WindowRemoved(1),
                Event::FocusChanged(None),
            ]
        );
        assert_eq!(model.key_of(1), None);
    }

    #[test]
    fn a_window_whose_tabs_close_first_goes_with_the_last_of_them() {
        let mut model = model_with_window();
        assert_eq!(
            model.tab_closed(1, true, 0),
            [Event::TabRemoved {
                tab_id: 1,
                window_id: 1,
                is_window_closing: false
            }]
        );
        assert_eq!(
            model.tab_closed(2, true, 0),
            [
                Event::TabRemoved {
                    tab_id: 2,
                    window_id: 1,
                    is_window_closing: false
                },
                Event::WindowRemoved(1),
                Event::FocusChanged(None),
            ]
        );
        let closing = Report {
            closing: true,
            ..report(10, &[1, 2], Some(0), true)
        };
        assert!(model.report(closing, true, 0).unwrap().is_empty());
        assert!(model.windows().is_empty());
        assert_eq!(model.key_of(1), None);
    }

    #[test]
    fn a_tab_that_closes_after_it_left_its_window_was_in_that_window() {
        let mut model = model_with_window();
        assert!(
            model
                .report(report(10, &[1], Some(0), true), true, 0)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            model.tab_closed(2, true, 0),
            [Event::TabRemoved {
                tab_id: 2,
                window_id: 1,
                is_window_closing: false
            }]
        );
    }

    #[test]
    fn the_focus_leaves_to_a_window_that_extensions_do_not_see_and_comes_back() {
        let mut model = model_with_window();
        model.tab_opened(3, false, true, 0);
        model.report(report(20, &[3], Some(0), false), true, 0).unwrap();
        assert!(model.windows()[0].is_last_focused);
        // NB: The window that gains the focus reports before the one that loses it, so the focus moves at once.
        assert_eq!(
            model.report(report(20, &[3], Some(0), true), true, 0).unwrap(),
            [Event::FocusChanged(Some(2))]
        );
        assert!(
            model
                .report(report(10, &[1, 2], Some(0), false), true, 0)
                .unwrap()
                .is_empty()
        );
        assert!(model.windows()[1].is_last_focused);
        // NB: The focus leaves every window, as for a window of another application.
        assert_eq!(
            model.report(report(20, &[3], Some(0), false), true, 0).unwrap(),
            [Event::FocusChanged(None)]
        );
        assert!(model.windows()[1].is_last_focused && !model.windows()[1].focused);
        assert_eq!(
            model.report(report(10, &[1, 2], Some(0), true), true, 0).unwrap(),
            [Event::FocusChanged(Some(1))]
        );
        assert!(model.windows()[0].is_last_focused);
    }

    #[test]
    fn a_report_out_of_bounds_tells_what_it_can() {
        let mut model = model_with_window();
        assert!(
            model
                .report(report(10, &[1, 2], Some(2), true), true, 0)
                .unwrap()
                .is_empty()
        );
        assert_eq!(model.placement_of(1).map(|placement| placement.active), Some(false));
        // NB: Of a report that is too long, the tabs that come first count, and it may still close the window.
        let mut slots: Vec<u64> = (100..).take(MAX_TABS_PER_REPORT - 2).collect();
        slots.extend([2, 1, 3]);
        model.tab_opened(3, false, true, 0);
        let closing = Report {
            closing: true,
            ..report(10, &slots, Some(0), true)
        };
        model.report(closing, true, 0).unwrap();
        assert_eq!(model.placement_of(2).map(|placement| placement.index), Some(0));
        assert_eq!(model.placement_of(1).map(|placement| placement.index), Some(1));
        assert_eq!(model.placement_of(3), None);
        assert!(model.tab_closed(1, true, 0).contains(&Event::TabRemoved {
            tab_id: 1,
            window_id: 1,
            is_window_closing: true
        }));
    }

    #[test]
    fn moves_go_to_positions_in_the_strips_of_the_ui() {
        let mut model = model_with_window();
        model.tab_opened(3, false, true, 0);
        model.tab_opened(4, false, true, 0);
        // NB: Window 1 shows a tab without a page first, and window 2 one between its two tabs.
        let first = Report {
            slots: vec![None, Some(1), Some(2)],
            ..report(10, &[], Some(1), true)
        };
        let second = Report {
            slots: vec![Some(3), None, Some(4)],
            ..report(20, &[], Some(0), false)
        };
        model.report(first, true, 0).unwrap();
        model.report(second, true, 0).unwrap();
        let step = |tab_id, from_key, to_key, index| TabMove {
            tab_id,
            from_key,
            to_key,
            index,
        };
        let mut moves = vec![step(1, 10, 10, 1), step(3, 20, 10, 0), step(4, 20, 10, 9)];
        model.to_strip_positions(&mut moves);
        let positions: Vec<u32> = moves.iter().map(|step| step.index).collect();
        // NB: Tab 1 goes after tab 2, tab 3 before tab 2, and tab 4 to the end of the strip.
        assert_eq!(positions, [2, 1, 4]);
    }

    #[test]
    fn moves_count_the_tabs_as_the_planner_does() {
        let mut model = model_with_window();
        model.tab_opened(3, false, true, 0);
        // NB: Tab 1 waits for a report, so extensions still see it first in window 1, whose strip has view 9 and tab
        //     3 now. Tab 2 stays before tab 3.
        model.report(report(10, &[1, 2, 3], Some(0), true), true, 0).unwrap();
        model.report(report(10, &[2, 9, 3], Some(0), true), true, 0).unwrap();
        let mut moves = vec![TabMove {
            tab_id: 2,
            from_key: 10,
            to_key: 10,
            index: 1,
        }];
        model.to_strip_positions(&mut moves);
        assert_eq!(moves[0].index, 1);

        // NB: Window 2 took tab 1 in a newer report, so it left the strip of window 1 that the older report tells.
        let mut model = model_with_window();
        model.tab_opened(3, false, true, 0);
        model.report(report(10, &[2, 1], Some(0), true), true, 0).unwrap();
        model.report(report(20, &[2, 3], Some(0), false), true, 0).unwrap();
        let mut moves = vec![TabMove {
            tab_id: 3,
            from_key: 20,
            to_key: 10,
            index: 0,
        }];
        model.to_strip_positions(&mut moves);
        assert_eq!(moves[0].index, 0);
    }

    #[test]
    fn a_forgotten_window_leaves_its_tabs_to_windows_of_their_own() {
        let mut model = model_with_window();
        let events = model.forget_window(10, false, 0);
        assert!(events.contains(&Event::WindowRemoved(1)));
        assert_eq!(model.key_of(1), None);
        assert!(model.placement_of(1).is_some_and(|placement| placement.window_id != 1));
        assert!(model.forget_window(10, false, 0).is_empty());
    }

    #[test]
    fn moves_count_only_the_tabs_that_extensions_see() {
        let mut model = model_with_window();
        model.tab_opened(3, false, true, 0);
        model.report(report(20, &[3], Some(0), false), true, 0).unwrap();
        // NB: View 9 is no tab, so the second tab that extensions see in window 1 is tab 2, after it and tab 1.
        model.report(report(10, &[9, 1, 2], Some(1), true), true, 0).unwrap();
        let mut moves = vec![TabMove {
            tab_id: 3,
            from_key: 20,
            to_key: 10,
            index: 1,
        }];
        model.to_strip_positions(&mut moves);
        assert_eq!(moves[0].index, 2);
    }

    #[test]
    fn a_tab_that_is_yet_to_open_moves_as_others_do() {
        let mut model = model_with_window();
        model.report(report(10, &[9, 1, 2], Some(1), true), true, 0).unwrap();
        // NB: Tab 0 is the tab that tabs.create() opens, which goes before tab 2, the second that extensions see.
        let mut moves = vec![TabMove {
            tab_id: 0,
            from_key: 10,
            to_key: 10,
            index: 1,
        }];
        model.to_strip_positions(&mut moves);
        assert_eq!(moves[0].index, 2);
    }

    #[test]
    fn an_open_tab_moves_among_the_tabs_as_they_stand() {
        let mut model = model_with_window();
        model.tab_opened(3, false, true, 0);
        model.tab_opened(4, false, true, 0);
        // NB: View 9 is no tab. Tab 3 went before tab 2 already, and tab 4 opened at the end, so the second tab that
        //     extensions see is tab 3, and tab 4 goes before it.
        model
            .report(report(10, &[9, 1, 3, 2, 4], Some(1), true), true, 0)
            .unwrap();
        let mut moves = vec![TabMove {
            tab_id: 4,
            from_key: 10,
            to_key: 10,
            index: 1,
        }];
        model.to_strip_positions(&mut moves);
        assert_eq!(moves[0].index, 2);
    }

    #[test]
    fn a_report_that_names_a_view_twice_changes_nothing() {
        let mut model = model_with_window();
        model.tab_opened(3, false, true, 0);
        let report = Report {
            slots: vec![Some(3), None, None, Some(3)],
            ..report(20, &[], None, true)
        };
        assert!(model.report(report, true, 0).is_none());
        assert_eq!(model.key_of(2), None);
        assert!(model.windows()[0].focused);
    }

    #[test]
    fn a_report_after_the_closing_one_changes_nothing() {
        let mut model = model_with_window();
        model.tab_opened(3, false, true, 0);
        model.report(report(20, &[3], Some(0), false), true, 0).unwrap();
        let closing = Report {
            closing: true,
            ..report(10, &[1, 2], Some(0), false)
        };
        model.report(closing, true, 0).unwrap();
        model.report(report(20, &[3], Some(0), true), true, 0).unwrap();
        assert!(model.report(report(10, &[1, 2], Some(0), true), true, 0).is_none());
        assert!(model.tick(true, 0).is_empty());
        assert!(model.windows().iter().all(|window| window.focused == (window.id == 2)));
    }

    #[test]
    fn without_a_ui_a_tab_that_left_a_reported_window_waits_until_that_window_closes() {
        let mut model = WindowModel::new();
        model.tab_opened(1, false, false, 0);
        model.tab_opened(2, false, false, 0);
        model.report(report(10, &[1, 2], Some(0), false), false, 0).unwrap();
        let window_id = model.placement_of(2).unwrap().window_id;
        assert!(
            model
                .report(report(10, &[1], Some(0), false), false, 0)
                .unwrap()
                .is_empty()
        );
        assert_eq!(model.next_deadline(), None);
        assert!(model.tick(false, u64::MAX - 1).is_empty());
        assert_eq!(
            model.placement_of(2).map(|placement| placement.window_id),
            Some(window_id)
        );
        let closing = Report {
            closing: true,
            ..report(10, &[1], Some(0), false)
        };
        let events = model.report(closing, false, 0).unwrap();
        assert!(events.contains(&Event::TabDetached {
            tab_id: 2,
            old_window_id: window_id,
            old_position: 1
        }));
        assert_ne!(
            model.placement_of(2).map(|placement| placement.window_id),
            Some(window_id)
        );
    }

    #[test]
    fn a_window_that_never_had_the_focus_is_behind_those_that_had_it() {
        // NB: Without a UI, no window has the focus, and the tab that opened first is in the current window.
        let mut model = WindowModel::new();
        model.tab_opened(1, false, false, 0);
        model.tab_opened(2, false, false, 0);
        assert!(model.windows()[0].is_last_focused && !model.windows()[1].is_last_focused);

        let mut model = model_with_window();
        model.report(report(10, &[1, 2], Some(0), false), true, 0).unwrap();
        model.tab_opened(3, false, true, 0);
        model.report(report(20, &[3], Some(0), false), true, 0).unwrap();
        assert!(model.windows()[0].is_last_focused && !model.windows()[1].is_last_focused);
    }

    #[test]
    fn the_longest_increasing_run_is_found() {
        assert_eq!(longest_increasing(&[]), Vec::<usize>::new());
        let mut run = longest_increasing(&[3, 0, 1, 2]);
        run.sort_unstable();
        assert_eq!(run, [1, 2, 3]);
        let mut run = longest_increasing(&[1, 2, 0, 3]);
        run.sort_unstable();
        assert_eq!(run, [0, 1, 3]);
    }
}
