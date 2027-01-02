/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;

use ak::{Utf16FlyString, Utf16String};

use super::heap::{HEAP, Header, TestCell, To, heap_of, load, save, words};
use crate::field::SavedBytes;
use crate::{AnyCell, Kind, Loader, Refusal, Rule, Snapshot, SnapshotField, StandsFor, Writer};

#[repr(C)]
#[derive(Snapshot)]
#[snapshot(kind, after = Playlist::count_songs)]
struct Playlist {
    header: Header,
    #[snapshot("title")]
    title: Utf16String,
    #[snapshot("songs")]
    songs: RefCell<Vec<Song>>,
    #[snapshot("next playlist")]
    next: Cell<Option<To<Playlist>>>,
    #[snapshot(made_again = "after_load() counts them")]
    count_of_songs: Cell<u32>,
    #[snapshot(lost = "how loud it was", init = Cell::new(0.5))]
    volume: Cell<f64>,
    #[snapshot(waits_for = "a download")]
    bytes_to_download: Cell<u32>,
    #[snapshot(refused = "songs of the radio")]
    is_of_the_radio: Cell<bool>,
}

#[derive(Snapshot, Clone, Debug, PartialEq)]
struct Song {
    #[snapshot("name")]
    name: Utf16String,
    #[snapshot("source")]
    source: Source,
    #[snapshot(made_again = "from the source")]
    cover: Option<Vec<u8>>,
}

#[derive(Snapshot, Clone, Debug, PartialEq)]
enum Source {
    Silence,
    #[snapshot("bytes of a file")]
    File(SavedBytes),
    Stream {
        address: Utf16FlyString,
        r#loop: bool,
        #[snapshot(lost = "how many times it was tried", init = 7)]
        attempts: u32,
    },
    Clip(#[snapshot("from")] i32, #[snapshot("to")] i32),
}

/// Extends a playlist.
#[repr(C)]
#[derive(Snapshot)]
#[snapshot(kind = "SharedPlaylist", after = SharedPlaylist::count_listeners)]
struct SharedPlaylist {
    base: Playlist,
    #[snapshot("listeners")]
    listeners: Vec<Utf16FlyString>,
    #[snapshot(made_again = "after_load() counts them")]
    count_of_listeners_and_songs: Cell<u32>,
}

impl Playlist {
    fn count_songs(&self, _: &mut Loader<'_>) -> Result<(), Refusal> {
        let count = u32::try_from(self.songs.borrow().len());
        self.count_of_songs
            .set(count.map_err(|_| Refusal::damaged("a playlist is too long"))?);
        Ok(())
    }
}

impl SharedPlaylist {
    fn count_listeners(&self, _: &mut Loader<'_>) -> Result<(), Refusal> {
        let count = u32::try_from(self.listeners.len()).ok();
        let sum = count.and_then(|count| count.checked_add(self.base.count_of_songs.get()));
        let sum = sum.ok_or_else(|| Refusal::damaged("a playlist has too many listeners"))?;
        self.count_of_listeners_and_songs.set(sum);
        Ok(())
    }
}

static PLAYLIST: Kind = kind_of::<Playlist>();
static SHARED_PLAYLIST: Kind = kind_of::<SharedPlaylist>();

impl TestCell for Playlist {
    const KIND: &'static Kind = &PLAYLIST;
}

impl TestCell for SharedPlaylist {
    const KIND: &'static Kind = &SHARED_PLAYLIST;
}

/// The kind of a cell that starts out with nothing but its header.
pub const fn kind_of<T: TestCell + Snapshot>() -> Kind {
    Kind::of::<T>(|loader| {
        let cell: AnyCell = heap_of(loader).allocate::<T>().cast();
        // SAFETY: Every cell of the heap starts with its header.
        unsafe { cell.cast().write(Header(Rule::Written(<T as TestCell>::KIND))) };
        Ok(cell)
    })
}

fn song(name: &str, source: Source) -> Song {
    Song {
        name: Utf16String::from_utf8(name),
        source,
        cover: None,
    }
}

fn songs() -> Vec<Song> {
    let stream = Source::Stream {
        address: Utf16FlyString::from_utf8("radio"),
        r#loop: true,
        attempts: 7,
    };
    vec![
        song("Silence", Source::Silence),
        song("Файл", Source::File(SavedBytes(vec![0, 1, 255]))),
        song("Stream", stream),
        song("Clip", Source::Clip(-5, 100)),
    ]
}

fn playlist(header: Header, songs: Vec<Song>) -> Playlist {
    Playlist {
        header,
        title: Utf16String::from_utf8("Songs"),
        songs: RefCell::new(songs),
        next: Cell::new(None),
        count_of_songs: Cell::new(0),
        volume: Cell::new(1.0),
        bytes_to_download: Cell::new(0),
        is_of_the_radio: Cell::new(false),
    }
}

#[test]
fn a_type_comes_back_with_the_fields_that_say_so() {
    let playlist = To::new(|header| playlist(header, songs()));
    playlist.next.set(Some(playlist));
    playlist.songs.borrow_mut()[0].cover = Some(vec![1]);
    let file = save(playlist).unwrap();

    let loaded = load::<Playlist>(&file, &[&PLAYLIST]).unwrap();
    assert_eq!(loaded.title, playlist.title);
    assert_eq!(*loaded.songs.borrow(), songs());
    assert_eq!(loaded.next.get().unwrap().0, loaded.0);
    assert_eq!((loaded.count_of_songs.get(), loaded.volume.get()), (4, 0.5));
    assert_eq!(save(loaded).unwrap(), file);
}

#[test]
fn a_cell_has_the_fields_of_the_one_that_it_extends() {
    let shared = To::new(|header| SharedPlaylist {
        base: playlist(header, songs()),
        listeners: vec![Utf16FlyString::from_utf8("Anna")],
        count_of_listeners_and_songs: Cell::new(0),
    });
    let loaded = load::<SharedPlaylist>(&save(shared).unwrap(), &[&SHARED_PLAYLIST]).unwrap();
    assert_eq!(*loaded.base.songs.borrow(), songs());
    assert_eq!(loaded.listeners, shared.listeners);
    assert_eq!(
        (loaded.base.volume.get(), loaded.count_of_listeners_and_songs.get()),
        (0.5, 5)
    );
}

#[test]
fn what_makes_a_cell_can_give_a_field_its_value() {
    #[repr(C)]
    #[derive(Snapshot)]
    #[snapshot(kind, after = Speaker::turn_on)]
    struct Speaker {
        header: Header,
        #[snapshot("volume")]
        volume: u32,
        #[snapshot(made_with_cell = "every computer has its own")]
        device: &'static str,
        #[snapshot(made_again = "after_load() turns it on")]
        is_on: Cell<bool>,
    }
    impl Speaker {
        fn turn_on(&self, _: &mut Loader<'_>) {
            self.is_on.set(true);
        }
    }
    static SPEAKER: Kind = Kind::of::<Speaker>(|loader| {
        let cell = heap_of(loader).allocate::<Speaker>();
        let speaker = Speaker {
            header: Header(Rule::Written(&SPEAKER)),
            volume: 0,
            device: "here",
            is_on: Default::default(),
        };
        // SAFETY: There is room for one.
        unsafe { cell.write(speaker) };
        Ok(cell.cast())
    });
    impl TestCell for Speaker {
        const KIND: &'static Kind = &SPEAKER;
    }

    let speaker = To::new(|header| Speaker {
        header,
        volume: 7,
        device: "elsewhere",
        is_on: Cell::new(false),
    });
    let loaded = load::<Speaker>(&save(speaker).unwrap(), &[&SPEAKER]).unwrap();
    assert_eq!((loaded.volume, loaded.device, loaded.is_on.get()), (7, "here", true));
}

#[test]
fn a_page_is_refused_while_a_field_is_set_that_it_waits_for() {
    let first = To::new(|header| playlist(header, Vec::new()));
    let second = To::new(|header| playlist(header, Vec::new()));
    first.next.set(Some(second));
    second.bytes_to_download.set(100);
    let refusals = save(first).unwrap_err();
    assert_eq!(
        words(&refusals),
        ["a download (at Playlist → next playlist → bytes_to_download)"]
    );
    assert!(refusals[0].is_temporary);
    second.bytes_to_download.set(0);
    assert!(save(first).is_ok());
}

#[test]
fn a_page_is_refused_for_good_if_a_field_is_set_that_refuses_it() {
    let playlist = To::new(|header| playlist(header, Vec::new()));
    playlist.is_of_the_radio.set(true);
    let refusals = save(playlist).unwrap_err();
    assert_eq!(words(&refusals), ["songs of the radio (at Playlist → is_of_the_radio)"]);
    assert!(!refusals[0].is_temporary);
}

#[test]
fn what_is_in_the_way_is_named_with_all_fields_around_it() {
    #[derive(Snapshot)]
    struct Seat {
        #[snapshot("guest")]
        guest: Option<To<Playlist>>,
        #[snapshot(waits_for = "a phone call")]
        is_on_the_phone: bool,
    }
    #[derive(Snapshot)]
    enum Table {
        Free,
        Taken { seat: Seat, waiter: Option<To<Playlist>> },
        Reserved(Seat),
    }
    #[repr(C)]
    #[derive(Snapshot)]
    #[snapshot(kind = "Room")]
    struct Room {
        header: Header,
        #[snapshot("tables")]
        tables: Vec<Table>,
        #[snapshot("owner")]
        owner: Option<To<Playlist>>,
    }
    static ROOM: Kind = kind_of::<Room>();
    impl TestCell for Room {
        const KIND: &'static Kind = &ROOM;
    }

    let busy = To::new(|header| playlist(header, Vec::new()));
    busy.bytes_to_download.set(100);
    let seat = |guest, is_on_the_phone| Seat { guest, is_on_the_phone };
    let taken = |seat, waiter| vec![Table::Free, Table::Taken { seat, waiter }];
    for (tables, owner, expected) in [
        (
            taken(seat(Some(busy), false), None),
            None,
            "a download (at Room → tables → seat → guest → bytes_to_download)",
        ),
        (
            taken(seat(None, false), Some(busy)),
            None,
            "a download (at Room → tables → waiter → bytes_to_download)",
        ),
        (
            taken(seat(None, true), None),
            None,
            "a phone call (at Room → tables → seat → is_on_the_phone)",
        ),
        (
            vec![Table::Reserved(seat(Some(busy), false))],
            None,
            "a download (at Room → tables → guest → bytes_to_download)",
        ),
        (
            taken(seat(None, false), None),
            Some(busy),
            "a download (at Room → owner → bytes_to_download)",
        ),
    ] {
        let room = To::new(|header| Room { header, tables, owner });
        assert_eq!(words(&save(room).unwrap_err()), [expected]);
    }
}

#[test]
fn a_type_that_could_not_be_read_again_is_not_saved() {
    type Layers<T> = Option<Option<Option<Option<Option<Option<Option<Option<T>>>>>>>>;
    #[repr(C)]
    #[derive(Snapshot)]
    #[snapshot(kind = "Onion")]
    struct Onion {
        header: Header,
        #[snapshot("layers")]
        layers: Layers<Layers<Option<bool>>>,
    }
    static ONION: Kind = kind_of::<Onion>();
    impl TestCell for Onion {
        const KIND: &'static Kind = &ONION;
    }

    let onion = To::new(|header| Onion { header, layers: None });
    assert_eq!(
        words(&save(onion).unwrap_err()),
        ["a type nests too deeply (at Onion, layers)"]
    );
}

#[test]
fn what_a_field_starts_with_can_come_from_the_loader_or_a_function_of_any_name() {
    fn value() -> u32 {
        7
    }
    #[derive(Snapshot)]
    struct Shelf {
        #[snapshot(made_again = "that of the page", init = loader.vm.addr())]
        address_of_heap: usize,
    }
    #[repr(C)]
    #[derive(Snapshot)]
    #[snapshot(kind = "Counter")]
    struct Counter {
        header: Header,
        #[snapshot("count")]
        count: u32,
        #[snapshot(lost = "how often it was shown", init = value())]
        times_shown: u32,
        #[snapshot("shelf")]
        shelf: Shelf,
        #[snapshot(made_again = "that of the page", init = loader.vm.addr())]
        address_of_heap: usize,
    }
    static COUNTER: Kind = kind_of::<Counter>();
    impl TestCell for Counter {
        const KIND: &'static Kind = &COUNTER;
    }

    let counter = To::new(|header| Counter {
        header,
        count: 3,
        times_shown: 100,
        shelf: Shelf { address_of_heap: 0 },
        address_of_heap: 0,
    });
    let loaded = load::<Counter>(&save(counter).unwrap(), &[&COUNTER]).unwrap();
    assert_eq!((loaded.count, loaded.times_shown), (3, 7));
    let address = (&raw const HEAP).addr();
    assert_eq!(
        [loaded.address_of_heap, loaded.shelf.address_of_heap],
        [address, address]
    );
}

#[test]
fn the_description_has_the_names_that_the_fields_say() {
    let fields = (SHARED_PLAYLIST.fields)();
    let names: Vec<_> = fields.iter().map(|field| field.name.as_str()).collect();
    assert_eq!(names, ["title", "songs", "next playlist", "listeners"]);
    assert_eq!(
        Song::wire().to_string(),
        "(name: text, source: one of (Silence | bytes of a file: bytes | Stream: (address: text, loop: boolean) | \
         Clip: (from: signed, to: signed)))"
    );
}

/// A time as another crate could have it, with nothing but functions.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Minutes(u32);

#[derive(Snapshot)]
struct SavedMinutes {
    #[snapshot("hours")]
    hours: u32,
    #[snapshot("minutes")]
    minutes: u32,
}

impl StandsFor<Minutes> for SavedMinutes {
    fn of(&Minutes(minutes): &Minutes, _: &mut Writer<'_>) -> Self {
        Self {
            hours: minutes / 60,
            minutes: minutes % 60,
        }
    }

    fn into_field(self, _: &mut Loader<'_>) -> Result<Minutes, Refusal> {
        let minutes = self.hours.checked_mul(60);
        let minutes = minutes.and_then(|minutes| minutes.checked_add(self.minutes));
        minutes
            .map(Minutes)
            .ok_or_else(|| Refusal::damaged("a time is too long"))
    }
}

#[derive(Snapshot, Clone, Debug, Default, PartialEq)]
struct Every<T: SnapshotField> {
    #[snapshot("small integers")]
    small: (u8, (u16, i16)),
    #[snapshot("integers")]
    medium: (u32, i32),
    #[snapshot("large integers")]
    large: (u64, (i64, usize)),
    #[snapshot("floats")]
    floats: (f32, f64),
    #[snapshot("list")]
    list: Vec<bool>,
    #[snapshot("queue")]
    queue: VecDeque<u8>,
    #[snapshot("slice")]
    slice: Box<[i32]>,
    #[snapshot("cells")]
    cells: (Cell<bool>, RefCell<u8>),
    #[snapshot("boxes")]
    boxes: (Box<u8>, OnceCell<u8>),
    #[snapshot("optional")]
    optional: Option<Option<u8>>,
    #[snapshot("time", with = RefCell<Option<SavedMinutes>>)]
    time: RefCell<Option<Minutes>>,
    #[snapshot("other")]
    other: T,
}

#[repr(C)]
#[derive(Snapshot)]
#[snapshot(kind = "Holder")]
struct Holder {
    header: Header,
    #[snapshot("values")]
    values: Vec<Every<(f32, Utf16String)>>,
}

static HOLDER: Kind = kind_of::<Holder>();

impl TestCell for Holder {
    const KIND: &'static Kind = &HOLDER;
}

#[test]
fn every_type_of_field_comes_back() {
    let largest = Every {
        small: (u8::MAX, (u16::MAX, i16::MIN)),
        medium: (u32::MAX, i32::MIN),
        large: (u64::MAX, (i64::MIN, usize::MAX)),
        floats: (f32::MIN_POSITIVE, f64::MAX),
        list: vec![true, false],
        queue: [1, 2, 3].into(),
        slice: [-1, 1].into(),
        cells: (Cell::new(true), RefCell::new(5)),
        boxes: (Box::new(6), OnceCell::from(7)),
        optional: Some(None),
        time: RefCell::new(Some(Minutes(150))),
        other: (0.1, Utf16String::from_utf8("конец")),
    };
    let values = vec![Every::default(), largest];
    let holder = To::new(|header| Holder {
        header,
        values: values.clone(),
    });
    let file = save(holder).unwrap();
    assert_eq!(load::<Holder>(&file, &[&HOLDER]).unwrap().values, values);

    for position in 0..file.len() {
        for bit in 0..8 {
            let mut file = file.clone();
            file[position] ^= 1 << bit;
            if let Ok(holder) = load::<Holder>(&file, &[&HOLDER]) {
                assert!(save(holder).is_ok());
            }
        }
    }
}

#[test]
fn a_number_that_its_field_has_no_room_for_is_an_error() {
    #[repr(C)]
    #[derive(Snapshot)]
    #[snapshot(kind = "Number")]
    struct Number<T: SnapshotField> {
        header: Header,
        #[snapshot("number")]
        number: T,
    }
    static WIDE: Kind = kind_of::<Number<u64>>();
    static NARROW: Kind = kind_of::<Number<u8>>();
    impl TestCell for Number<u64> {
        const KIND: &'static Kind = &WIDE;
    }
    impl TestCell for Number<u8> {
        const KIND: &'static Kind = &NARROW;
    }

    let save_number = |number: u64| save(To::new(|header| Number { header, number })).unwrap();
    let load_number = |file: &[u8]| load::<Number<u8>>(file, &[&NARROW]).map(|cell| cell.number);
    assert_eq!(load_number(&save_number(255)), Ok(255));
    assert_eq!(
        load_number(&save_number(256)).unwrap_err().to_string(),
        "the file is damaged: a number is too large for its field (at Number)"
    );
}
