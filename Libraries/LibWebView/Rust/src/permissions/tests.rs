/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::PermissionDecision::{Allow, AllowOnce, Block};
use super::PermissionName::{Geolocation, Microphone, Notifications};
use super::*;
use crate::web_extensions::resource_path::tests::TemporaryDirectory;

const FIRST_VIEW: ViewId = ViewId(1);
const SECOND_VIEW: ViewId = ViewId(2);

fn maps() -> Option<SiteOrigin> {
    SiteOrigin::from_serialized("https://maps.example.com")
}

fn talk() -> Option<SiteOrigin> {
    SiteOrigin::from_serialized("https://talk.example.org")
}

/// A profile whose time only passes when a test says so.
struct Profile {
    directory: TemporaryDirectory,
    now: Rc<Cell<UnixDateTime>>,
}

impl Profile {
    fn new() -> Self {
        Self {
            directory: TemporaryDirectory::new("permissions"),
            now: Rc::new(Cell::new(UnixDateTime::from_seconds_since_epoch(1_800_000_000))),
        }
    }

    fn path(&self) -> PathBuf {
        self.directory.path.join("Permissions.json")
    }

    fn load(&self) -> Rc<PermissionStore> {
        let now = self.now.clone();
        PermissionStore::for_ordinary_session_with_clock(self.path(), Rc::new(move || now.get()))
    }

    fn advance(&self, seconds: i64) {
        self.now.set(self.now.get() + Duration::from_seconds(seconds));
    }
}

fn changes(change: PermissionChange) {
    assert_eq!(change, PermissionChange::Permissions);
}

fn changes_nothing(change: PermissionChange) {
    assert_eq!(change, PermissionChange::Nothing);
}

fn record(store: &PermissionStore, name: PermissionName, origin: &Option<SiteOrigin>, outcome: PromptOutcome) {
    changes(store.record_prompt_outcome(name, origin.as_ref(), outcome));
}

fn decide(
    store: &PermissionStore,
    name: PermissionName,
    origin: &Option<SiteOrigin>,
    decision: impl Into<Option<PermissionDecision>>,
) {
    changes(store.set_decision(name, origin.as_ref(), decision.into()));
}

#[track_caller]
fn expect(
    store: &PermissionStore,
    name: PermissionName,
    origin: &Option<SiteOrigin>,
    effective_state: EffectiveState,
    decision: impl Into<Option<PermissionDecision>>,
) {
    let permission = store.site_permission(name, origin.as_ref());
    assert_eq!(
        (permission.effective_state, permission.decision),
        (effective_state, decision.into())
    );
}

#[test]
fn a_lasting_decision_persists() {
    let profile = Profile::new();
    let store = profile.load();
    record(&store, Geolocation, &maps(), PromptOutcome::AllowAlways);
    record(&store, Microphone, &talk(), PromptOutcome::Block);
    for store in [store, profile.load()] {
        expect(&store, Geolocation, &maps(), EffectiveState::Granted, Allow);
        expect(&store, Microphone, &maps(), EffectiveState::Prompt, None);
        expect(&store, Microphone, &talk(), EffectiveState::Denied, Block);
    }
}

#[test]
fn a_one_time_grant_does_not_persist() {
    let profile = Profile::new();
    let store = profile.load();
    changes_nothing(store.set_view_presence(FIRST_VIEW, maps(), true));
    record(&store, Geolocation, &maps(), PromptOutcome::AllowOnce);
    expect(&store, Geolocation, &maps(), EffectiveState::Granted, AllowOnce);
    expect(&profile.load(), Geolocation, &maps(), EffectiveState::Prompt, None);
}

#[test]
fn the_file_has_the_decisions_and_the_embargoes() {
    let profile = Profile::new();
    let store = profile.load();
    decide(&store, Geolocation, &maps(), Allow);
    record(&store, Microphone, &talk(), PromptOutcome::Ignored);
    for _ in 0..3 {
        record(&store, Notifications, &talk(), PromptOutcome::Dismissed);
    }
    assert_eq!(
        std::fs::read_to_string(profile.path()).unwrap(),
        concat!(
            r#"{"version":1,"decisions":["#,
            r#"{"origin":"https://maps.example.com","permission":"geolocation","decision":"allow"}],"embargoes":["#,
            r#"{"origin":"https://talk.example.org","permission":"microphone","dismissals":0,"ignores":1,"until":null},"#,
            r#"{"origin":"https://talk.example.org","permission":"notifications","dismissals":0,"ignores":0,"#,
            r#""until":1800604800000}]}"#,
        )
    );
}

#[test]
fn what_makes_no_sense_in_the_file_is_left_out() {
    let profile = Profile::new();
    std::fs::write(
        profile.path(),
        r#"{"version":1,"decisions":[
            7,
            {"origin":"https://maps.example.com/path","permission":"geolocation","decision":"allow"},
            {"origin":"https://maps.example.com","permission":"microphone","decision":"allow-once"},
            {"origin":"data:,x","permission":"geolocation","decision":"block"},
            {"origin":"https://talk.example.org","permission":"telepathy","decision":"block"}
        ],"embargoes":[
            {"origin":"https://talk.example.org","permission":"geolocation","dismissals":300,"ignores":255},
            {"origin":"https://talk.example.org","permission":"microphone","dismissals":-1,"ignores":"1"}
        ]}"#,
    )
    .unwrap();
    let store = profile.load();
    assert_eq!(store.site_decisions(Geolocation), [(maps().unwrap(), Allow)]);
    assert_eq!(store.site_decisions(Microphone), []);
    expect(&store, Geolocation, &talk(), EffectiveState::Prompt, None);
    record(&store, Geolocation, &talk(), PromptOutcome::Ignored);
    expect(&store, Geolocation, &talk(), EffectiveState::Denied, None);

    for contents in [r#"{"version":2,"decisions":[]}"#, "[]", "{"] {
        std::fs::write(profile.path(), contents).unwrap();
        assert_eq!(profile.load().site_decisions(Geolocation), []);
    }
}

#[test]
fn resetting_a_site_leaves_the_others_alone() {
    let profile = Profile::new();
    let store = profile.load();
    decide(&store, Geolocation, &maps(), Allow);
    decide(&store, Microphone, &maps(), Block);
    decide(&store, Notifications, &maps(), Block);
    decide(&store, Microphone, &talk(), Block);
    changes(store.reset_origin(maps().as_ref()));
    for name in PermissionName::ALL {
        expect(&store, name, &maps(), EffectiveState::Prompt, None);
    }
    expect(&store, Microphone, &talk(), EffectiveState::Denied, Block);
    changes_nothing(store.reset_origin(maps().as_ref()));
}

#[test]
fn three_dismissals_embargo_for_seven_days() {
    let profile = Profile::new();
    let store = profile.load();
    record(&store, Geolocation, &maps(), PromptOutcome::Dismissed);
    record(&store, Geolocation, &maps(), PromptOutcome::Dismissed);
    expect(&store, Geolocation, &maps(), EffectiveState::Prompt, None);
    assert_eq!(store.site_permission(Geolocation, maps().as_ref()).dismissals, 2);
    record(&store, Geolocation, &maps(), PromptOutcome::Dismissed);
    expect(&store, Microphone, &maps(), EffectiveState::Prompt, None);
    expect(&profile.load(), Geolocation, &maps(), EffectiveState::Denied, None);

    profile.advance(7 * 86400 - 1);
    changes_nothing(store.run_expiry());
    expect(&store, Geolocation, &maps(), EffectiveState::Denied, None);
    profile.advance(1);
    changes(store.run_expiry());
    expect(&store, Geolocation, &maps(), EffectiveState::Prompt, None);
}

#[test]
fn four_ignores_embargo() {
    let profile = Profile::new();
    let store = profile.load();
    for _ in 0..3 {
        record(&store, Microphone, &talk(), PromptOutcome::Ignored);
    }
    expect(&store, Microphone, &talk(), EffectiveState::Prompt, None);
    record(&store, Microphone, &talk(), PromptOutcome::Ignored);
    expect(&store, Microphone, &talk(), EffectiveState::Denied, None);
}

#[test]
fn an_answer_resets_the_count_of_dismissals() {
    let profile = Profile::new();
    let store = profile.load();
    record(&store, Geolocation, &maps(), PromptOutcome::Dismissed);
    record(&store, Geolocation, &maps(), PromptOutcome::Dismissed);
    record(&store, Geolocation, &maps(), PromptOutcome::AllowAlways);
    decide(&store, Geolocation, &maps(), None);
    record(&store, Geolocation, &maps(), PromptOutcome::Dismissed);
    expect(&store, Geolocation, &maps(), EffectiveState::Prompt, None);
}

#[test]
fn a_cancelled_prompt_counts_for_nothing() {
    let profile = Profile::new();
    let store = profile.load();
    for _ in 0..5 {
        changes_nothing(store.record_prompt_outcome(Geolocation, maps().as_ref(), PromptOutcome::Cancelled));
    }
    expect(&store, Geolocation, &maps(), EffectiveState::Prompt, None);
}

#[test]
fn a_one_time_grant_ends_when_no_view_shows_the_site() {
    let profile = Profile::new();
    let store = profile.load();
    changes_nothing(store.set_view_presence(FIRST_VIEW, maps(), true));
    changes_nothing(store.set_view_presence(SECOND_VIEW, maps(), false));
    record(&store, Geolocation, &maps(), PromptOutcome::AllowOnce);

    assert_eq!(
        store.set_view_presence(FIRST_VIEW, talk(), true),
        PermissionChange::Deadline
    );
    expect(&store, Geolocation, &maps(), EffectiveState::Granted, AllowOnce);
    changes(store.remove_view(SECOND_VIEW));
    expect(&store, Geolocation, &maps(), EffectiveState::Prompt, None);
    changes_nothing(store.remove_view(SECOND_VIEW));
}

#[test]
fn a_one_time_grant_ends_after_five_minutes_hidden() {
    let profile = Profile::new();
    let store = profile.load();
    let set_visible = |is_visible| {
        assert_eq!(
            store.set_view_presence(FIRST_VIEW, maps(), is_visible),
            PermissionChange::Deadline
        );
    };
    changes_nothing(store.set_view_presence(FIRST_VIEW, maps(), true));
    record(&store, Geolocation, &maps(), PromptOutcome::AllowOnce);

    set_visible(false);
    profile.advance(4 * 60);
    changes_nothing(store.run_expiry());
    set_visible(true);
    set_visible(false);
    profile.advance(4 * 60);
    changes_nothing(store.run_expiry());
    expect(&store, Geolocation, &maps(), EffectiveState::Granted, AllowOnce);

    profile.advance(60);
    changes(store.run_expiry());
    expect(&store, Geolocation, &maps(), EffectiveState::Prompt, None);
}

#[test]
fn a_one_time_grant_ends_after_sixteen_hours_even_if_visible() {
    let profile = Profile::new();
    let store = profile.load();
    changes_nothing(store.set_view_presence(FIRST_VIEW, maps(), true));
    record(&store, Microphone, &maps(), PromptOutcome::AllowOnce);
    profile.advance(16 * 3600 - 1);
    changes_nothing(store.run_expiry());
    expect(&store, Microphone, &maps(), EffectiveState::Granted, AllowOnce);
    profile.advance(1);
    changes(store.run_expiry());
    expect(&store, Microphone, &maps(), EffectiveState::Prompt, None);
}

#[test]
fn the_next_deadline_is_the_earliest() {
    let profile = Profile::new();
    let store = profile.load();
    let in_seconds = |seconds| Some(profile.now.get() + Duration::from_seconds(seconds));
    assert_eq!(store.next_deadline(), None);
    changes_nothing(store.set_view_presence(FIRST_VIEW, maps(), true));
    record(&store, Geolocation, &maps(), PromptOutcome::AllowOnce);
    assert_eq!(store.next_deadline(), in_seconds(16 * 3600));
    assert_eq!(
        store.set_view_presence(FIRST_VIEW, maps(), false),
        PermissionChange::Deadline
    );
    assert_eq!(store.next_deadline(), in_seconds(5 * 60));

    // A grant given while the site is hidden ends as early.
    record(&store, Microphone, &maps(), PromptOutcome::AllowOnce);
    decide(&store, Geolocation, &maps(), None);
    assert_eq!(store.next_deadline(), in_seconds(5 * 60));
}

#[test]
fn the_system_denies_only_geolocation_that_the_user_allowed() {
    let profile = Profile::new();
    let store = profile.load();
    decide(&store, Geolocation, &maps(), Allow);
    decide(&store, Microphone, &maps(), Allow);
    changes(store.set_os_denies_geolocation(true));
    changes_nothing(store.set_os_denies_geolocation(true));
    expect(&store, Geolocation, &maps(), EffectiveState::Denied, Allow);
    expect(&store, Geolocation, &talk(), EffectiveState::Prompt, None);
    expect(&store, Microphone, &maps(), EffectiveState::Granted, Allow);
    changes(store.set_os_denies_geolocation(false));
    expect(&store, Geolocation, &maps(), EffectiveState::Granted, Allow);
}

#[test]
fn a_feature_that_is_off_for_every_site_is_off_for_allowed_ones() {
    let profile = Profile::new();
    let store = profile.load();
    decide(&store, Geolocation, &maps(), Allow);
    changes(store.set_global_default(Geolocation, EffectiveState::Denied));
    changes_nothing(store.set_global_default(Geolocation, EffectiveState::Denied));
    assert_eq!(store.global_default(Geolocation), EffectiveState::Denied);
    assert_eq!(store.global_default(Microphone), EffectiveState::Prompt);
    expect(&store, Geolocation, &maps(), EffectiveState::Denied, Allow);
    expect(&store, Geolocation, &talk(), EffectiveState::Denied, None);
    expect(&store, Geolocation, &None, EffectiveState::Denied, None);
    expect(&store, Microphone, &talk(), EffectiveState::Prompt, None);
    changes(store.set_global_default(Geolocation, EffectiveState::Prompt));
    expect(&store, Geolocation, &maps(), EffectiveState::Granted, Allow);
}

#[test]
fn a_private_session_has_the_blocks_of_the_ordinary_session() {
    let profile = Profile::new();
    let ordinary = profile.load();
    let private = PermissionStore::for_private_session(&ordinary);
    decide(&ordinary, Microphone, &maps(), Allow);
    expect(&private, Geolocation, &maps(), EffectiveState::Prompt, None);
    expect(&private, Microphone, &maps(), EffectiveState::Prompt, None);

    let revision = private.revision();
    decide(&ordinary, Geolocation, &maps(), Block);
    expect(&private, Geolocation, &maps(), EffectiveState::Denied, Block);
    assert!(private.revision() > revision);
    assert_eq!(private.site_decisions(Geolocation), []);

    // An answer that a private prompt collected before the block is stale now, and stays so once the block is lifted.
    let generation = |store: &PermissionStore| store.site_permission(Geolocation, maps().as_ref()).decision_generation;
    let generation_while_blocked = generation(&private);
    assert!(generation_while_blocked > 0);
    decide(&ordinary, Geolocation, &maps(), None);
    assert!(generation(&private) > generation_while_blocked);
}

#[test]
fn a_decision_of_a_private_session_stays_in_it() {
    let profile = Profile::new();
    let ordinary = profile.load();
    let private = PermissionStore::for_private_session(&ordinary);
    record(&private, Geolocation, &maps(), PromptOutcome::AllowAlways);
    expect(&private, Geolocation, &maps(), EffectiveState::Granted, Allow);
    expect(&ordinary, Geolocation, &maps(), EffectiveState::Prompt, None);
    assert!(!profile.path().exists());
}

// The sessions are torn down in no set order, so a private one can outlive the ordinary one that it reads from. It then
// stops reading from it.
#[test]
fn a_private_session_can_outlive_the_ordinary_session() {
    let profile = Profile::new();
    let ordinary = profile.load();
    changes(ordinary.set_global_default(Geolocation, EffectiveState::Denied));
    decide(&ordinary, Geolocation, &maps(), Block);
    let private = PermissionStore::for_private_session(&ordinary);
    expect(&private, Geolocation, &maps(), EffectiveState::Denied, Block);
    let revision = private.revision();

    drop(ordinary);
    expect(&private, Geolocation, &maps(), EffectiveState::Prompt, None);
    assert_eq!(private.revision(), revision);
}

#[test]
fn only_a_change_moves_the_revision() {
    let profile = Profile::new();
    let store = profile.load();
    let revision = store.revision();
    decide(&store, Geolocation, &maps(), Allow);
    let revision_with_decision = store.revision();
    assert!(revision_with_decision > revision);
    changes_nothing(store.set_decision(Geolocation, maps().as_ref(), Some(Allow)));
    changes_nothing(store.set_decision(Geolocation, talk().as_ref(), None));
    assert_eq!(store.revision(), revision_with_decision);
}

#[test]
fn nothing_is_kept_for_an_opaque_origin() {
    let profile = Profile::new();
    let store = profile.load();
    let opaque = SiteOrigin::from_serialized("null");
    assert_eq!(opaque, None);
    changes_nothing(store.record_prompt_outcome(Geolocation, opaque.as_ref(), PromptOutcome::AllowAlways));
    changes_nothing(store.record_prompt_outcome(Geolocation, opaque.as_ref(), PromptOutcome::Dismissed));
    changes_nothing(store.set_decision(Geolocation, opaque.as_ref(), Some(Block)));
    changes_nothing(store.reset_origin(opaque.as_ref()));
    expect(&store, Geolocation, &opaque, EffectiveState::Prompt, None);
    assert_eq!(store.site_decisions(Geolocation), []);
}

#[test]
fn site_decisions_are_of_one_permission() {
    let profile = Profile::new();
    let store = profile.load();
    decide(&store, Geolocation, &maps(), Allow);
    decide(&store, Geolocation, &talk(), Block);
    decide(&store, Microphone, &talk(), Allow);
    record(&store, Notifications, &talk(), PromptOutcome::Dismissed);
    assert_eq!(
        store.site_decisions(Geolocation),
        [(maps().unwrap(), Allow), (talk().unwrap(), Block)]
    );
    assert_eq!(store.site_decisions(Notifications), []);
}

#[test]
fn time_can_pass_for_one_site_only() {
    let profile = Profile::new();
    let store = profile.load();
    for origin in [maps(), talk()] {
        for _ in 0..3 {
            record(&store, Geolocation, &origin, PromptOutcome::Dismissed);
        }
    }
    changes(store.age_origin(maps().as_ref(), Duration::from_seconds(7 * 86400)));
    expect(&store, Geolocation, &maps(), EffectiveState::Prompt, None);
    expect(&store, Geolocation, &talk(), EffectiveState::Denied, None);
}

#[test]
fn every_decision_moves_the_generation_of_the_site() {
    let profile = Profile::new();
    let store = profile.load();
    let generation = || store.site_permission(Microphone, talk().as_ref()).decision_generation;
    let mut last_generation = generation();
    let mut expect_moved = || {
        assert!(generation() > last_generation);
        last_generation = generation();
    };
    decide(&store, Microphone, &talk(), Block);
    expect_moved();
    changes_nothing(store.set_decision(Microphone, talk().as_ref(), Some(Block)));
    expect_moved();
    decide(&store, Microphone, &talk(), None);
    expect_moved();
    changes_nothing(store.reset_origin(talk().as_ref()));
    expect_moved();
}
