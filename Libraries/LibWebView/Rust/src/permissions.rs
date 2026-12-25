/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The permission decisions of a browsing session, keyed by the top-level origin that each was made for. Those of the
//! ordinary session are kept in a file. Those of a private session live in memory only, and it also honors every block
//! that the ordinary session holds.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use ak::time::{Duration, UnixDateTime};
use liburl_rust::url::{BasicParseOptions, basic_parse};
use serde_json::{Value, json};

use crate::json_file;

/// How long after no tab shows the site any more a one-time grant ends.
const BACKGROUND_TIMEOUT: Duration = Duration::from_seconds(5 * 60);
/// How long a one-time grant lasts at most.
const ONE_TIME_MAXIMUM: Duration = Duration::from_seconds(16 * 60 * 60);
/// How long a site may not ask again after the user has turned its prompts away too many times.
const EMBARGO: Duration = Duration::from_seconds(7 * 24 * 60 * 60);

const DISMISSALS_BEFORE_EMBARGO: u8 = 3;
const IGNORES_BEFORE_EMBARGO: u8 = 4;
const PERSISTENCE_VERSION: i64 = 1;

/// The powerful features whose permission the UI process asks the user for, as in Web::Permissions::PermissionName.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PermissionName {
    Camera,
    Geolocation,
    Microphone,
    Notifications,
}

pub const PERMISSION_COUNT: usize = 4;

impl PermissionName {
    pub const ALL: [Self; PERMISSION_COUNT] = [Self::Camera, Self::Geolocation, Self::Microphone, Self::Notifications];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Camera => "camera",
            Self::Geolocation => "geolocation",
            Self::Microphone => "microphone",
            Self::Notifications => "notifications",
        }
    }
}

/// What a site gets for a permission once every input is applied, as in Web::Permissions::EffectiveState.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EffectiveState {
    Granted,
    Denied,
    Prompt,
}

/// A decision that the user made for a site, as in WebView::PermissionDecision.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PermissionDecision {
    Allow,
    AllowOnce,
    Block,
}

/// How the user answered a permission prompt, as in Web::Permissions::PromptOutcome.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PromptOutcome {
    AllowAlways,
    AllowOnce,
    Block,
    Dismissed,
    Ignored,
    Cancelled,
}

/// What a call changed, for the owner of the store to pass on.
#[repr(u8)]
#[must_use]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PermissionChange {
    Nothing,
    /// Only when the next grant expires.
    Deadline,
    /// Anything else, which can also be when the next grant expires.
    Permissions,
}

/// The serialization of a tuple origin, which no other origin has. Nothing is kept for an opaque origin.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct SiteOrigin(String);

impl SiteOrigin {
    pub fn from_serialized(origin: &str) -> Option<Self> {
        (origin != "null").then(|| Self(origin.to_owned()))
    }

    fn of_url(url: &str) -> Option<Self> {
        Self::from_serialized(&basic_parse(url, BasicParseOptions::new())?.origin().serialize())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

struct Entry {
    name: PermissionName,
    origin: SiteOrigin,
    decision: Option<PermissionDecision>,
    decided_at: UnixDateTime,
    hidden_since: Option<UnixDateTime>,
    dismissals: u8,
    ignores: u8,
    embargo_until: Option<UnixDateTime>,
}

impl Entry {
    fn new(name: PermissionName, origin: SiteOrigin, decided_at: UnixDateTime) -> Self {
        Self {
            name,
            origin,
            decision: None,
            decided_at,
            hidden_since: None,
            dismissals: 0,
            ignores: 0,
            embargo_until: None,
        }
    }

    fn says_only(&self, decision: Option<PermissionDecision>) -> bool {
        self.decision == decision && self.dismissals == 0 && self.ignores == 0 && self.embargo_until.is_none()
    }

    fn deadlines(&self) -> impl Iterator<Item = UnixDateTime> {
        let is_one_time = self.decision == Some(PermissionDecision::AllowOnce);
        [
            is_one_time.then(|| self.decided_at + ONE_TIME_MAXIMUM),
            self.hidden_since
                .filter(|_| is_one_time)
                .map(|hidden_since| hidden_since + BACKGROUND_TIMEOUT),
            self.embargo_until,
        ]
        .into_iter()
        .flatten()
    }
}

/// What a view shows, which one-time grants end by.
struct ViewPresence {
    /// Nothing for an opaque origin.
    origin: Option<SiteOrigin>,
    is_visible: bool,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub struct ViewId(pub u64);

type Clock = Rc<dyn Fn() -> UnixDateTime>;

struct State {
    persistence_path: Option<PathBuf>,
    clock: Clock,
    entries: Vec<Entry>,
    views: HashMap<ViewId, ViewPresence>,
    generations: HashMap<(PermissionName, SiteOrigin), u64>,
    global_defaults: [EffectiveState; PermissionName::ALL.len()],
    os_denies_geolocation: bool,
    revision: u64,
}

/// What the store holds of a site for one permission.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SitePermission {
    pub effective_state: EffectiveState,
    /// A private session has the blocks of the ordinary session as decisions of its own, since they bind it as well.
    pub decision: Option<PermissionDecision>,
    /// Moves with every decision made for the site, however it was made, so that an answer to a prompt can tell if
    /// anything was decided while the prompt was up.
    pub decision_generation: u64,
    pub dismissals: u8,
}

pub struct PermissionStore {
    state: RefCell<State>,
    /// The store of the ordinary session, for that of a private one. Weak, since the two sessions are torn down in no
    /// set order.
    ordinary_session: Option<Weak<PermissionStore>>,
    /// The last revision seen of the ordinary session, whose changes may change what this one reports.
    ordinary_session_revision: Cell<u64>,
}

impl PermissionStore {
    pub fn for_ordinary_session(persistence_path: PathBuf) -> Rc<Self> {
        Self::for_ordinary_session_with_clock(persistence_path, Rc::new(UnixDateTime::now))
    }

    fn for_ordinary_session_with_clock(persistence_path: PathBuf, clock: Clock) -> Rc<Self> {
        let entries = std::fs::read(&persistence_path)
            .ok()
            .and_then(|contents| entries_from_json(&serde_json::from_slice(&contents).ok()?))
            .unwrap_or_default();
        Self::new(Some(persistence_path), clock, entries, None)
    }

    pub fn for_private_session(ordinary_session: &Rc<Self>) -> Rc<Self> {
        assert!(ordinary_session.ordinary_session.is_none());
        let clock = ordinary_session.state.borrow().clock.clone();
        Self::new(None, clock, Vec::new(), Some(Rc::downgrade(ordinary_session)))
    }

    fn new(
        persistence_path: Option<PathBuf>,
        clock: Clock,
        entries: Vec<Entry>,
        ordinary_session: Option<Weak<Self>>,
    ) -> Rc<Self> {
        Rc::new(Self {
            state: RefCell::new(State {
                persistence_path,
                clock,
                entries,
                views: HashMap::new(),
                generations: HashMap::new(),
                global_defaults: [EffectiveState::Prompt; PermissionName::ALL.len()],
                os_denies_geolocation: false,
                revision: 0,
            }),
            ordinary_session,
            ordinary_session_revision: Cell::new(0),
        })
    }

    fn ordinary_session(&self) -> Option<Rc<Self>> {
        self.ordinary_session.as_ref()?.upgrade()
    }

    /// Moves with every change of what the store reports.
    pub fn revision(&self) -> u64 {
        if let Some(ordinary_session) = self.ordinary_session() {
            self.ordinary_session_revision.set(ordinary_session.revision());
        }
        self.state.borrow().revision + self.ordinary_session_revision.get()
    }

    /// What a site with no decision of its own gets: Prompt, or Denied when the user has turned the feature off.
    pub fn global_default(&self, name: PermissionName) -> EffectiveState {
        match self.ordinary_session() {
            Some(ordinary_session) => ordinary_session.global_default(name),
            None => self.state.borrow().global_defaults[name as usize],
        }
    }

    fn os_denies_geolocation(&self) -> bool {
        match self.ordinary_session() {
            Some(ordinary_session) => ordinary_session.os_denies_geolocation(),
            None => self.state.borrow().os_denies_geolocation,
        }
    }

    /// What there is for the site, which is nothing but the default for one with an opaque origin.
    pub fn site_permission(&self, name: PermissionName, origin: Option<&SiteOrigin>) -> SitePermission {
        let global_default = self.global_default(name);
        let Some(origin) = origin else {
            return SitePermission {
                effective_state: global_default,
                decision: None,
                decision_generation: 0,
                dismissals: 0,
            };
        };

        let inherited = self
            .ordinary_session()
            .map(|ordinary_session| ordinary_session.site_permission(name, Some(origin)));
        let is_blocked_in_ordinary_session =
            inherited.is_some_and(|inherited| inherited.decision == Some(PermissionDecision::Block));

        let state = self.state.borrow();
        let entry = state.find_entry(name, origin);
        let decision = if is_blocked_in_ordinary_session {
            Some(PermissionDecision::Block)
        } else {
            entry.and_then(|entry| entry.decision)
        };

        let effective_state = if decision == Some(PermissionDecision::Block) {
            EffectiveState::Denied
        } else if entry
            .and_then(|entry| entry.embargo_until)
            .is_some_and(|embargo_until| state.now() < embargo_until)
        {
            // AD-HOC: While the user's dismissals keep a site from asking, it reads as denied, though nothing is stored
            //         as a decision.
            EffectiveState::Denied
        } else if decision.is_some() {
            // A feature the user turned off for every site, or the system denies the browser, stays off for a site the
            // user allowed too. The decision is kept for when it's back on.
            if global_default == EffectiveState::Denied
                || (name == PermissionName::Geolocation && self.os_denies_geolocation())
            {
                EffectiveState::Denied
            } else {
                EffectiveState::Granted
            }
        } else {
            global_default
        };

        // The generation of a private session moves with that of the ordinary session for the same site too, so an
        // answer given while the ordinary session blocked the site (and even unblocked it again) is stale.
        let decision_generation = state.generations.get(&(name, origin.clone())).copied().unwrap_or(0)
            + inherited.map_or(0, |inherited| inherited.decision_generation);

        SitePermission {
            effective_state,
            decision,
            decision_generation,
            dismissals: entry.map_or(0, |entry| entry.dismissals),
        }
    }

    /// The decisions that this session holds itself.
    pub fn site_decisions(&self, name: PermissionName) -> Vec<(SiteOrigin, PermissionDecision)> {
        let state = self.state.borrow();
        let entries = state.entries.iter().filter(|entry| entry.name == name);
        entries
            .filter_map(|entry| Some((entry.origin.clone(), entry.decision?)))
            .collect()
    }

    /// No decision returns the site to asking.
    pub fn set_decision(
        &self,
        name: PermissionName,
        origin: Option<&SiteOrigin>,
        decision: Option<PermissionDecision>,
    ) -> PermissionChange {
        let Some(origin) = origin else {
            return PermissionChange::Nothing;
        };
        let mut state = self.state.borrow_mut();
        state.bump_generation(name, origin);

        let is_unchanged = match state.find_entry(name, origin) {
            Some(entry) => entry.says_only(decision),
            None => decision.is_none(),
        };
        if is_unchanged {
            return PermissionChange::Nothing;
        }

        let now = state.now();
        let is_hidden_grant =
            decision == Some(PermissionDecision::AllowOnce) && state.is_visible(origin).is_some_and(|visible| !visible);
        *state.ensure_entry(name, origin) = Entry {
            decision,
            hidden_since: is_hidden_grant.then_some(now),
            ..Entry::new(name, origin.clone(), now)
        };
        state.did_change()
    }

    pub fn reset_origin(&self, origin: Option<&SiteOrigin>) -> PermissionChange {
        let Some(origin) = origin else {
            return PermissionChange::Nothing;
        };
        let mut state = self.state.borrow_mut();
        for name in PermissionName::ALL {
            state.bump_generation(name, origin);
        }
        let count = state.entries.len();
        state.entries.retain(|entry| entry.origin != *origin);
        if state.entries.len() == count {
            return PermissionChange::Nothing;
        }
        state.did_change()
    }

    pub fn record_prompt_outcome(
        &self,
        name: PermissionName,
        origin: Option<&SiteOrigin>,
        outcome: PromptOutcome,
    ) -> PermissionChange {
        let decision = match outcome {
            PromptOutcome::AllowAlways => Some(PermissionDecision::Allow),
            PromptOutcome::AllowOnce => Some(PermissionDecision::AllowOnce),
            PromptOutcome::Block => Some(PermissionDecision::Block),
            PromptOutcome::Cancelled => return PermissionChange::Nothing,
            PromptOutcome::Dismissed | PromptOutcome::Ignored => None,
        };
        if decision.is_some() {
            return self.set_decision(name, origin, decision);
        }
        let Some(origin) = origin else {
            return PermissionChange::Nothing;
        };

        let mut state = self.state.borrow_mut();
        state.bump_generation(name, origin);
        let now = state.now();
        let entry = state.ensure_entry(name, origin);
        // NB: The counts can be any that the file had.
        if outcome == PromptOutcome::Dismissed {
            entry.dismissals = entry.dismissals.saturating_add(1);
        } else {
            entry.ignores = entry.ignores.saturating_add(1);
        }
        if entry.dismissals >= DISMISSALS_BEFORE_EMBARGO || entry.ignores >= IGNORES_BEFORE_EMBARGO {
            entry.dismissals = 0;
            entry.ignores = 0;
            entry.embargo_until = Some(now + EMBARGO);
        }
        state.did_change()
    }

    /// Each view reports the origin of the top-level document that it shows, and whether it is visible.
    pub fn set_view_presence(&self, view: ViewId, origin: Option<SiteOrigin>, is_visible: bool) -> PermissionChange {
        let mut state = self.state.borrow_mut();
        state.views.insert(view, ViewPresence { origin, is_visible });
        state.apply_presence()
    }

    pub fn remove_view(&self, view: ViewId) -> PermissionChange {
        let mut state = self.state.borrow_mut();
        if state.views.remove(&view).is_none() {
            return PermissionChange::Nothing;
        }
        state.apply_presence()
    }

    /// Sets it for this session and every private one, so this is only for the store of the ordinary session.
    pub fn set_global_default(&self, name: PermissionName, global_default: EffectiveState) -> PermissionChange {
        assert!(self.ordinary_session.is_none());
        let mut state = self.state.borrow_mut();
        if std::mem::replace(&mut state.global_defaults[name as usize], global_default) == global_default {
            return PermissionChange::Nothing;
        }
        state.did_change()
    }

    /// As for `set_global_default()`.
    pub fn set_os_denies_geolocation(&self, denies: bool) -> PermissionChange {
        assert!(self.ordinary_session.is_none());
        let mut state = self.state.borrow_mut();
        if std::mem::replace(&mut state.os_denies_geolocation, denies) == denies {
            return PermissionChange::Nothing;
        }
        state.did_change()
    }

    /// The earliest time at which `run_expiry()` has something to expire.
    pub fn next_deadline(&self) -> Option<UnixDateTime> {
        self.state.borrow().entries.iter().flat_map(Entry::deadlines).min()
    }

    pub fn run_expiry(&self) -> PermissionChange {
        self.state.borrow_mut().run_expiry()
    }

    /// Makes the time pass for the entries of one origin only, so that tests which run at once don't disturb each other.
    pub fn age_origin(&self, origin: Option<&SiteOrigin>, duration: Duration) -> PermissionChange {
        let mut state = self.state.borrow_mut();
        let entries = state.entries.iter_mut();
        for entry in entries.filter(|entry| Some(&entry.origin) == origin) {
            entry.decided_at -= duration;
            for time in [&mut entry.hidden_since, &mut entry.embargo_until]
                .into_iter()
                .flatten()
            {
                *time -= duration;
            }
        }
        state.run_expiry()
    }
}

impl State {
    fn now(&self) -> UnixDateTime {
        (self.clock)()
    }

    fn find_entry(&self, name: PermissionName, origin: &SiteOrigin) -> Option<&Entry> {
        self.entries
            .iter()
            .find(|entry| entry.name == name && entry.origin == *origin)
    }

    fn ensure_entry(&mut self, name: PermissionName, origin: &SiteOrigin) -> &mut Entry {
        let now = self.now();
        ensure_entry(&mut self.entries, name, origin, now)
    }

    fn bump_generation(&mut self, name: PermissionName, origin: &SiteOrigin) {
        *self.generations.entry((name, origin.clone())).or_default() += 1;
    }

    /// Whether any view that shows the site is visible, if any shows it.
    fn is_visible(&self, origin: &SiteOrigin) -> Option<bool> {
        let views = self.views.values();
        views
            .filter(|view| view.origin.as_ref() == Some(origin))
            .map(|view| view.is_visible)
            .reduce(|a, b| a || b)
    }

    fn apply_presence(&mut self) -> PermissionChange {
        let now = self.now();
        let mut entries = std::mem::take(&mut self.entries);
        let mut change = PermissionChange::Nothing;
        for entry in &mut entries {
            if entry.decision != Some(PermissionDecision::AllowOnce) {
                continue;
            }
            let is_visible = self.is_visible(&entry.origin);
            if is_visible.is_none() {
                entry.decision = None;
                entry.hidden_since = None;
                change = PermissionChange::Permissions;
            } else if is_visible == Some(entry.hidden_since.is_some()) {
                entry.hidden_since = entry.hidden_since.xor(Some(now));
                if change == PermissionChange::Nothing {
                    change = PermissionChange::Deadline;
                }
            }
        }
        self.entries = entries;
        if change == PermissionChange::Permissions {
            return self.did_change();
        }
        change
    }

    fn run_expiry(&mut self) -> PermissionChange {
        let now = self.now();
        let mut has_changed = false;
        for entry in &mut self.entries {
            if entry
                .embargo_until
                .take_if(|embargo_until| now >= *embargo_until)
                .is_some()
            {
                has_changed = true;
            }
            // NB: An embargo that is left ends later than now.
            let ends_grant = entry.decision == Some(PermissionDecision::AllowOnce)
                && entry.deadlines().any(|deadline| now >= deadline);
            if ends_grant {
                entry.decision = None;
                entry.hidden_since = None;
                has_changed = true;
            }
        }
        if !has_changed {
            return PermissionChange::Nothing;
        }
        self.did_change()
    }

    fn did_change(&mut self) -> PermissionChange {
        self.entries.retain(|entry| !entry.says_only(None));
        self.revision += 1;
        if let Some(path) = &self.persistence_path {
            persist(path, &self.entries);
        }
        PermissionChange::Permissions
    }
}

fn ensure_entry<'a>(
    entries: &'a mut Vec<Entry>,
    name: PermissionName,
    origin: &SiteOrigin,
    decided_at: UnixDateTime,
) -> &'a mut Entry {
    let index = entries
        .iter()
        .position(|entry| entry.name == name && entry.origin == *origin)
        .unwrap_or_else(|| {
            entries.push(Entry::new(name, origin.clone(), decided_at));
            entries.len() - 1
        });
    &mut entries[index]
}

/// The entries that `json_from_entries()` wrote. Those that make no sense are left out.
fn entries_from_json(json: &Value) -> Option<Vec<Entry>> {
    if json["version"].as_i64() != Some(PERSISTENCE_VERSION) {
        return None;
    }

    let key_of = |object: &Value| {
        let name = object["permission"].as_str()?;
        let name = PermissionName::ALL
            .into_iter()
            .find(|candidate| candidate.as_str() == name)?;
        Some((name, SiteOrigin::of_url(object["origin"].as_str()?)?))
    };
    let mut entries = Vec::new();

    for object in json["decisions"].as_array().into_iter().flatten() {
        let decision = match object["decision"].as_str() {
            Some("allow") => PermissionDecision::Allow,
            Some("block") => PermissionDecision::Block,
            _ => continue,
        };
        if let Some((name, origin)) = key_of(object) {
            ensure_entry(&mut entries, name, &origin, UnixDateTime::epoch()).decision = Some(decision);
        }
    }

    for object in json["embargoes"].as_array().into_iter().flatten() {
        let Some((name, origin)) = key_of(object) else {
            continue;
        };
        let count = |key: &str| {
            object[key]
                .as_u64()
                .and_then(|count| count.try_into().ok())
                .unwrap_or(0)
        };
        let entry = ensure_entry(&mut entries, name, &origin, UnixDateTime::epoch());
        entry.dismissals = count("dismissals");
        entry.ignores = count("ignores");
        if let Some(until) = object["until"].as_i64() {
            entry.embargo_until = Some(UnixDateTime::from_milliseconds_since_epoch(until));
        }
    }

    entries.retain(|entry| !entry.says_only(None));
    Some(entries)
}

fn json_from_entries(entries: &[Entry]) -> Value {
    let decisions = entries.iter().filter_map(|entry| {
        let decision = match entry.decision? {
            PermissionDecision::Allow => "allow",
            PermissionDecision::Block => "block",
            // NB: A one-time grant ends with the session.
            PermissionDecision::AllowOnce => return None,
        };
        Some(json!({ "origin": entry.origin.0, "permission": entry.name.as_str(), "decision": decision }))
    });
    let embargoes = entries
        .iter()
        .filter(|entry| !entry.says_only(entry.decision))
        .map(|entry| {
            json!({
                "origin": entry.origin.0,
                "permission": entry.name.as_str(),
                "dismissals": entry.dismissals,
                "ignores": entry.ignores,
                "until": entry.embargo_until.map(UnixDateTime::milliseconds_since_epoch),
            })
        });
    json!({
        "version": PERSISTENCE_VERSION,
        "decisions": decisions.collect::<Vec<_>>(),
        "embargoes": embargoes.collect::<Vec<_>>(),
    })
}

fn persist(path: &Path, entries: &[Entry]) {
    if let Err(error) = json_file::write(path, json_from_entries(entries).to_string().as_bytes()) {
        // NB: eprintln!() panics if it cannot write.
        writeln!(std::io::stderr(), "Unable to persist site permissions: {error}").ok();
    }
}

#[cfg(test)]
mod tests;
