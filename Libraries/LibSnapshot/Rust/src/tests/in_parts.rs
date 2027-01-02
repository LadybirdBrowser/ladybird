/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::{Cell, OnceCell, RefCell};
use core::mem::offset_of;
use std::collections::HashMap;

use super::derived::kind_of;
use super::heap::{Header, TestCell, To, load, save, words};
use crate::flags::{AnswerOfFlag, Flag, assert_that_no_file_has_any};
use crate::in_parts::assert_that_files_have;
use crate::{Kind, Loader, Refusal, SavedFlags, Snapshot, SnapshotField, SnapshotFlags, SnapshotInParts, Wire, Writer};

const ACTIVITY_IS_SEEKING: u16 = 1 << 3;
const ACTIVITY_SHOWS_TITLE: u16 = 1 << 15;
const ACTIVITY_IS_SHARED: u16 = 1 << 0;
const ACTIVITY_THAT_NOBODY_THOUGHT_OF: u16 = 1 << 7;

#[derive(SnapshotFlags)]
#[repr(u16)]
enum Activity {
    #[snapshot(waits_for = "a player that seeks")]
    IsSeeking = ACTIVITY_IS_SEEKING,
    #[snapshot(made_again = "by the title")]
    ShowsTitle = ACTIVITY_SHOWS_TITLE,
    #[snapshot(refused = "a player that other devices follow")]
    IsShared = ACTIVITY_IS_SHARED,
}

#[derive(SnapshotFlags)]
#[repr(u8)]
enum Setting {
    #[snapshot("shuffles")]
    Shuffles = 1 << 5,
    #[snapshot(made_again = "by what makes the player")]
    IsNew = 1 << 1,
    #[snapshot("repeats")]
    Repeats = 1 << 0,
    #[snapshot(in_part = SavedCore::volume)]
    IsMuted = 1 << 2,
    #[snapshot(refused = "a player in kiosk mode")]
    IsKiosk = 1 << 7,
}

#[repr(C)]
#[derive(Snapshot)]
#[snapshot(kind = "Player")]
struct Player {
    header: Header,
    #[snapshot("core")]
    core: Core,
}

/// The file has a SavedCore of it.
#[derive(SnapshotInParts)]
struct Core {
    #[snapshot(in_part = SavedCore::volume)]
    volume: Cell<u32>,
    #[snapshot(in_part = SavedCore::settings)]
    settings: Cell<u8>,
    #[snapshot(made_again = "by what makes the player")]
    speed: Cell<f64>,
    #[snapshot(flags = Activity)]
    activities: Cell<u16>,
    #[snapshot(waits_for = "a download")]
    bytes_to_download: Cell<u32>,
    #[snapshot(refused = "a player with an equalizer")]
    equalizer: RefCell<Vec<u32>>,
    #[snapshot(in_parts)]
    extras: OnceCell<Box<Extras>>,
}

#[derive(Default, SnapshotInParts)]
struct Extras {
    #[snapshot(refused = "lyrics")]
    lyrics: OnceCell<String>,
    #[snapshot(in_parts)]
    timer: Timer,
    #[snapshot(in_parts)]
    rooms: RefCell<HashMap<u32, Room>>,
}

#[derive(Default, SnapshotInParts)]
struct Timer(#[snapshot(waits_for = "a sleep timer")] Cell<Option<u32>>);

#[derive(Default, SnapshotInParts)]
struct Room(#[snapshot(refused = "a player in several rooms")] Cell<u32>);

#[derive(Snapshot)]
struct SavedCore {
    #[snapshot("volume")]
    volume: u32,
    #[snapshot("settings")]
    settings: SavedFlags<Setting>,
}

static PLAYER: Kind = kind_of::<Player>();

impl TestCell for Player {
    const KIND: &'static Kind = &PLAYER;
}

impl Core {
    fn new() -> Self {
        Self {
            volume: Cell::new(5),
            settings: Cell::new(Setting::IsNew as u8 | Setting::Repeats as u8),
            speed: Cell::new(1.0),
            activities: Cell::new(0),
            bytes_to_download: Cell::new(0),
            equalizer: RefCell::default(),
            extras: OnceCell::new(),
        }
    }
}

impl SnapshotField for Core {
    fn wire() -> Wire {
        SavedCore::wire()
    }

    fn write(&self, writer: &mut Writer<'_>) {
        self.refuse_what_files_lack(writer);
        let saved = SavedCore {
            volume: self.volume.get(),
            settings: SavedFlags::new(self.settings.get()),
        };
        saved.write(writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let (core, saved) = (Self::new(), SavedCore::read(loader)?);
        core.volume.set(saved.volume);
        saved.settings.put_into(&core.settings);
        Ok(core)
    }
}

fn new_player() -> To<Player> {
    To::new(|header| Player {
        header,
        core: Core::new(),
    })
}

#[test]
fn a_word_comes_back_with_the_flags_that_have_a_name() {
    let player = new_player();
    player.core.volume.set(7);
    player.core.speed.set(2.0);
    player
        .core
        .settings
        .set(Setting::Shuffles as u8 | Setting::IsMuted as u8);
    player.core.activities.set(ACTIVITY_SHOWS_TITLE);
    player.core.extras.get_or_init(Box::default);
    let file = save(player).unwrap();

    let loaded = load::<Player>(&file, &[&PLAYER]).unwrap();
    assert_eq!(loaded.core.volume.get(), 7);
    assert_eq!(loaded.core.speed.get(), 1.0);
    assert_eq!(
        loaded.core.settings.get(),
        Setting::Shuffles as u8 | Setting::IsNew as u8
    );
    assert_eq!(
        SavedCore::wire().to_string(),
        "(volume: unsigned, settings: (shuffles: boolean, repeats: boolean))"
    );
}

#[test]
fn everything_that_is_set_and_not_in_the_file_refuses_the_page() {
    let player = new_player();
    player
        .core
        .settings
        .set(Setting::Repeats as u8 | Setting::IsKiosk as u8);
    player.core.activities.set(ACTIVITY_IS_SEEKING | ACTIVITY_IS_SHARED);
    player.core.bytes_to_download.set(100);
    player.core.equalizer.borrow_mut().push(1);
    let extras = player.core.extras.get_or_init(Box::default);
    extras.lyrics.get_or_init(String::new);
    extras.timer.0.set(Some(0));
    extras.rooms.borrow_mut().insert(3, Room(Cell::new(1)));

    let refusals = save(player).err().unwrap();
    assert_eq!(
        words(&refusals),
        [
            "a player that seeks (at Player → core → activities)",
            "a player that other devices follow (at Player → core → activities)",
            "a download (at Player → core → bytes_to_download)",
            "a player with an equalizer (at Player → core → equalizer)",
            "lyrics (at Player → core → extras → lyrics)",
            "a sleep timer (at Player → core → extras → timer → 0)",
            "a player in several rooms (at Player → core → extras → rooms → 0)",
            "a player in kiosk mode (at Player → core → settings)",
        ]
    );
    let is_temporary: Vec<_> = refusals.iter().map(|refusal| refusal.is_temporary).collect();
    assert_eq!(is_temporary, [true, false, true, false, false, true, false, false]);
}

#[test]
fn a_flag_that_was_forgotten_refuses_the_page() {
    for (settings, activities, field) in [
        (0, ACTIVITY_THAT_NOBODY_THOUGHT_OF, "activities"),
        (1 << 6, 0, "settings"),
    ] {
        let player = new_player();
        player.core.settings.set(settings);
        player.core.activities.set(activities);
        let refusals = save(player).err().unwrap();
        let bits = u16::from(settings) | activities;
        assert!(refusals[0].what.ends_with(&format!(" does not have: {bits:#b}")));
        assert_eq!(refusals[0].path, format!("Player → core → {field}"));
    }
}

#[test]
#[should_panic(expected = "files do not have that field of the struct")]
fn no_field_is_in_part_of_one_that_files_lack() {
    #[derive(Snapshot)]
    struct SavedSong {
        #[snapshot("title")]
        title: u32,
        #[snapshot(lost = "how often it was played")]
        plays: u32,
    }
    assert_that_files_have::<SavedSong>(offset_of!(SavedSong, title));
    assert_that_files_have::<SavedSong>(offset_of!(SavedSong, plays));
}

#[test]
#[should_panic(expected = "files have some of these flags")]
fn a_word_with_flags_that_files_have_needs_a_record() {
    assert_that_no_file_has_any::<Activity>();
    assert_that_no_file_has_any::<Setting>();
}

#[test]
#[should_panic(expected = "a flag has one bit of the word")]
fn two_bits_are_no_flag() {
    Flag::new(1 << 7, AnswerOfFlag::LeftOut);
    Flag::new(1 << 7 | 1, AnswerOfFlag::LeftOut);
}
