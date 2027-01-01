/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::{Cell, RefCell};

use ak::Utf16String;

use super::heap::{Header, TestCell, To, heap_of, load, save, save_unchecked, words};
use crate::body::{Body, Reference, check_descriptions};
use crate::stream::ByteWriter;
use crate::wire::{Field, Wire, write_fields};
use crate::{Kind, Loader, Refusal, Rule, Writer};

#[repr(C)]
struct Person {
    header: Header,
    name: Utf16String,
    friends: RefCell<Vec<To<Person>>>,
    pet: Cell<Option<To<Pet>>>,
    is_on_the_phone: Cell<bool>,
    /// Not in the file, as the list says it.
    count_of_friends: Cell<usize>,
}

#[repr(C)]
struct Pet {
    header: Header,
    weight: f64,
    owner: Cell<Option<To<Person>>>,
}

impl TestCell for Person {
    const KIND: &'static Kind = &PERSON;
}

impl TestCell for Pet {
    const KIND: &'static Kind = &PET;
}

static PERSON: Kind = Kind {
    name: "Person",
    fields: || {
        vec![
            Field::new("name", Wire::Text),
            Field::new("friends", Wire::list(Wire::Reference)),
            Field::new("pet", Wire::optional(Wire::Reference)),
        ]
    },
    write: |cell, writer| {
        let person = To::<Person>(cell.cast());
        if person.is_on_the_phone.get() {
            writer.refuse_for_now("a phone call");
        }
        writer.enter_field("name");
        writer.write_text(person.name.as_units());
        writer.enter_field("friends");
        writer.write_unsigned(person.friends.borrow().len() as u64);
        person.friends.borrow().iter().for_each(|friend| friend.write(writer));
        writer.enter_field("pet");
        write_optional_reference(person.pet.get(), writer);
    },
    holds_weakly: false,
    make: |loader| Ok(heap_of(loader).allocate::<Person>().cast()),
    read: |cell, loader| {
        let person = Person {
            header: Header(Rule::Written(&PERSON)),
            name: loader.read_text()?,
            friends: RefCell::new(
                (0..loader.read_count()?)
                    .map(|_| To::read(loader))
                    .collect::<Result<_, _>>()?,
            ),
            pet: Cell::new(read_optional_reference(loader)?),
            is_on_the_phone: Cell::new(false),
            count_of_friends: Cell::new(0),
        };
        // SAFETY: make() made room for one.
        unsafe { cell.cast().write(person) };
        Ok(())
    },
    after_load: |cell, _| {
        let person = To::<Person>(cell.cast());
        person.count_of_friends.set(person.friends.borrow().len());
        Ok(())
    },
};

/// Has the pets of persons, for as long as anything else knows the person.
#[repr(C)]
struct Diary {
    header: Header,
    author: To<Person>,
    pets: Vec<(To<Person>, To<Pet>)>,
    next_volume: Option<To<Diary>>,
}

impl TestCell for Diary {
    const KIND: &'static Kind = &DIARY;
}

static DIARY: Kind = Kind {
    name: "Diary",
    fields: || {
        let entry = Wire::Record(vec![
            Field::new("person", Wire::Reference),
            Field::new("pet", Wire::Reference),
        ]);
        vec![
            Field::new("author", Wire::Reference),
            Field::new("pets", Wire::list(entry)),
            Field::new("next volume", Wire::optional(Wire::Reference)),
        ]
    },
    write: |cell, writer| {
        let diary = To::<Diary>(cell.cast());
        writer.enter_field("author");
        diary.author.write(writer);
        writer.enter_field("pets");
        let is_known = |(person, _): &&(To<Person>, To<Pet>)| writer.place_of(person.0.cast()).is_some();
        let (pets, others): (Vec<_>, Vec<_>) = diary.pets.iter().partition(is_known);
        for (person, pet) in others {
            // SAFETY: The cells stay forever.
            unsafe { writer.hold_while_key_lives(person.0.cast(), pet.0.cast()) };
        }
        writer.write_unsigned(pets.len() as u64);
        for (person, pet) in pets {
            person.write(writer);
            pet.write(writer);
        }
        writer.enter_field("next volume");
        write_optional_reference(diary.next_volume, writer);
    },
    holds_weakly: true,
    make: |loader| Ok(heap_of(loader).allocate::<Diary>().cast()),
    read: |cell, loader| {
        let diary = Diary {
            header: Header(Rule::Written(&DIARY)),
            author: To::read(loader)?,
            pets: (0..loader.read_count()?)
                .map(|_| Ok((To::read(loader)?, To::read(loader)?)))
                .collect::<Result<_, Refusal>>()?,
            next_volume: read_optional_reference(loader)?,
        };
        // SAFETY: make() made room for one.
        unsafe { cell.cast().write(diary) };
        Ok(())
    },
    after_load: |_, _| Ok(()),
};

static PET: Kind = Kind {
    name: "Pet",
    fields: || {
        vec![
            Field::new("weight", Wire::Double),
            Field::new("owner", Wire::optional(Wire::Reference)),
        ]
    },
    write: |cell, writer| {
        let pet = To::<Pet>(cell.cast());
        writer.enter_field("weight");
        writer.write_double(pet.weight);
        writer.enter_field("owner");
        write_optional_reference(pet.owner.get(), writer);
    },
    holds_weakly: false,
    make: |loader| Ok(heap_of(loader).allocate::<Pet>().cast()),
    read: |cell, loader| {
        let pet = Pet {
            header: Header(Rule::Written(&PET)),
            weight: loader.read_double()?,
            owner: Cell::new(read_optional_reference(loader)?),
        };
        // SAFETY: make() made room for one.
        unsafe { cell.cast().write(pet) };
        Ok(())
    },
    after_load: |_, _| Ok(()),
};

fn write_optional_reference<T: TestCell>(cell: Option<To<T>>, writer: &mut Writer<'_>) {
    writer.write_boolean(cell.is_some());
    if let Some(cell) = cell {
        cell.write(writer);
    }
}

fn read_optional_reference<T: TestCell>(loader: &mut Loader<'_>) -> Result<Option<To<T>>, Refusal> {
    loader.read_boolean()?.then(|| To::read(loader)).transpose()
}

fn person(name: &str) -> To<Person> {
    To::new(|header| Person {
        header,
        name: Utf16String::from_utf8(name),
        friends: RefCell::default(),
        pet: Cell::new(None),
        is_on_the_phone: Cell::new(false),
        count_of_friends: Cell::new(0),
    })
}

fn pet(rule: Rule) -> To<Pet> {
    To::with_rule(rule, |header| Pet {
        header,
        weight: 4.5,
        owner: Cell::new(None),
    })
}

/// Anna and Boris know each other, Boris knows himself as well, and they share a cat that knows only Boris.
fn anna() -> To<Person> {
    let (anna, boris, cat) = (person("Anna"), person("Борис"), pet(Rule::Written(&PET)));
    anna.friends.borrow_mut().push(boris);
    boris.friends.borrow_mut().extend([anna, boris]);
    for owner in [anna, boris] {
        owner.pet.set(Some(cat));
    }
    cat.owner.set(Some(boris));
    anna
}

fn load_person(file: &[u8]) -> Result<To<Person>, Refusal> {
    load(file, &[&PERSON, &PET])
}

#[test]
fn a_graph_with_cycles_comes_back() {
    let file = save(anna()).unwrap();
    let anna = load_person(&file).unwrap();
    let boris = anna.friends.borrow()[0];
    let cat = anna.pet.get().unwrap();
    assert_eq!(
        (&anna.name, &boris.name),
        (&Utf16String::from_utf8("Anna"), &Utf16String::from_utf8("Борис"))
    );
    let friends_of_boris: Vec<_> = boris.friends.borrow().iter().map(|friend| friend.0).collect();
    assert_eq!(friends_of_boris, [anna.0, boris.0]);
    assert_eq!(boris.pet.get().unwrap().0, cat.0);
    assert_eq!((cat.weight, cat.owner.get().unwrap().0), (4.5, boris.0));
    assert_eq!((anna.count_of_friends.get(), boris.count_of_friends.get()), (1, 2));
}

#[test]
fn the_same_page_gives_the_same_file() {
    let file = save(anna()).unwrap();
    assert_eq!(save(anna()).unwrap(), file);
    assert_eq!(save(load_person(&file).unwrap()).unwrap(), file);
}

#[test]
fn a_long_chain_does_not_use_up_the_stack() {
    const LENGTH: usize = 200_000;
    const LINK: &str = "friends";
    let first = person("");
    let mut last = first;
    for _ in 1..LENGTH {
        let next = person("");
        last.friends.borrow_mut().push(next);
        last = next;
    }
    last.is_on_the_phone.set(true);
    let refusals = words(&save(first).unwrap_err());
    assert_eq!(
        refusals,
        [format!(
            "a phone call (at {})",
            ["…"].into_iter().chain([LINK; 40]).collect::<Vec<_>>().join(" → ")
        )]
    );

    last.is_on_the_phone.set(false);
    let first = load_person(&save(first).unwrap()).unwrap();
    let next = |person: &To<Person>| person.friends.borrow().first().copied();
    assert_eq!(core::iter::successors(Some(first), next).count(), LENGTH);
}

#[test]
fn what_is_held_weakly_is_there_if_something_else_leads_to_it() {
    let pet_of = |owner| {
        let pet = pet(Rule::Written(&PET));
        pet.owner.set(owner);
        pet
    };
    let [anna, boris, carla, dmitri] = ["Anna", "Boris", "Carla", "Dmitri"].map(person);
    // Only Anna is known at first, and each of her, Boris and Carla leads to the next one through a diary.
    let second_volume = To::new(|header| Diary {
        header,
        author: anna,
        pets: vec![
            (carla, pet_of(None)),
            (dmitri, pet(Rule::Refused("a pet of nobody"))),
            (anna, pet_of(Some(boris))),
        ],
        next_volume: None,
    });
    let first_volume = To::new(|header| Diary {
        header,
        author: anna,
        pets: vec![(dmitri, pet_of(None)), (boris, pet_of(Some(carla)))],
        next_volume: Some(second_volume),
    });

    let file = save(first_volume).unwrap();
    let diary: To<Diary> = load(&file, &[&PERSON, &PET, &DIARY]).unwrap();
    let names = |diary: To<Diary>| -> Vec<_> { diary.pets.iter().map(|(person, _)| person.name.to_utf8()).collect() };
    assert_eq!(names(diary), ["Boris"]);
    assert_eq!(names(diary.next_volume.unwrap()), ["Carla", "Anna"]);

    dmitri.pet.set(Some(pet_of(Some(dmitri))));
    anna.friends.borrow_mut().push(dmitri);
    assert_eq!(
        words(&save(first_volume).unwrap_err()),
        ["a pet of nobody (at Diary → next volume → pets)"]
    );
}

#[test]
fn a_long_chain_of_what_is_held_weakly_does_not_take_long() {
    const LENGTH: usize = 100_000;
    let persons: Vec<_> = (0..LENGTH).map(|_| person("")).collect();
    let owned_by = |person| {
        let pet = pet(Rule::Written(&PET));
        pet.owner.set(Some(person));
        pet
    };
    let pets = persons.windows(2).map(|pair| (pair[0], owned_by(pair[1])));
    let diary = To::new(|header| Diary {
        header,
        author: persons[0],
        pets: pets.collect(),
        next_volume: None,
    });
    let diary: To<Diary> = load(&save(diary).unwrap(), &[&PERSON, &PET, &DIARY]).unwrap();
    assert_eq!(diary.pets.len(), LENGTH - 1);
}

#[test]
fn everything_in_the_way_is_named_with_the_way_to_it() {
    let anna = anna();
    let boris = anna.friends.borrow()[0];
    boris.pet.set(Some(pet(Rule::Refused("a pet that is not ours"))));
    boris.is_on_the_phone.set(true);
    let carla = person("Carla");
    carla.is_on_the_phone.set(true);
    carla.pet.set(Some(pet(Rule::WaitedFor("a pet at the vet"))));
    boris.friends.borrow_mut().push(carla);

    let refusals = save(anna).unwrap_err();
    assert_eq!(
        words(&refusals),
        [
            "a phone call ×2 (at Person → friends)",
            "a pet that is not ours (at Person → friends → pet)",
            "a pet at the vet (at Person → friends → friends → pet)",
        ]
    );
    let is_temporary: Vec<_> = refusals.iter().map(|refusal| refusal.is_temporary).collect();
    assert_eq!(is_temporary, [true, false, true]);
}

#[test]
fn a_path_has_the_names_of_cells_and_entries() {
    static WITH_NAMED_FRIENDS: Kind = Kind {
        write: |cell, writer| {
            let person = To::<Person>(cell.cast());
            writer.name_cell(|| person.name.to_utf8());
            writer.enter_field("friends");
            for friend in &*person.friends.borrow() {
                writer.enter_entry(|| friend.name.to_utf8());
                friend.write(writer);
            }
            writer.enter_field("pet");
            write_optional_reference(person.pet.get(), writer);
        },
        ..PERSON
    };
    let person_with_named_friends = |name| {
        let Person { name, .. } = &*person(name);
        To::with_rule(Rule::Written(&WITH_NAMED_FRIENDS), |header| Person {
            header,
            name: name.clone(),
            friends: RefCell::default(),
            pet: Cell::new(None),
            is_on_the_phone: Cell::new(false),
            count_of_friends: Cell::new(0),
        })
    };
    let [anna, boris, carla] = ["Anna", "Boris", "Carla"].map(person_with_named_friends);
    anna.friends.borrow_mut().extend([carla, boris]);
    boris.pet.set(Some(pet(Rule::Refused("a pet that is not ours"))));
    carla
        .friends
        .borrow_mut()
        .push(To::with_rule(Rule::Refused("a stranger"), |header| Person {
            header,
            name: Utf16String::from_utf8("Dmitri"),
            friends: RefCell::default(),
            pet: Cell::new(None),
            is_on_the_phone: Cell::new(false),
            count_of_friends: Cell::new(0),
        }));
    assert_eq!(
        words(&save_unchecked(anna).unwrap_err()),
        [
            "a stranger (at Anna → Carla → Dmitri)",
            "a pet that is not ours (at Anna → Boris → pet)",
        ]
    );
}

#[test]
fn what_is_in_the_way_for_good_somewhere_is_not_temporary() {
    for rules in [
        [Rule::WaitedFor("a pet"), Rule::Refused("a pet")],
        [Rule::Refused("a pet"), Rule::WaitedFor("a pet")],
    ] {
        let (anna, boris) = (person("Anna"), person("Boris"));
        anna.friends.borrow_mut().push(boris);
        for (owner, rule) in [anna, boris].into_iter().zip(rules) {
            owner.pet.set(Some(pet(rule)));
        }
        let refusals = save(anna).unwrap_err();
        assert_eq!(words(&refusals), ["a pet ×2 (at Person → pet)"]);
        assert!(!refusals[0].is_temporary);
    }
}

#[test]
fn only_so_many_things_in_the_way_are_named() {
    static REFUSING: Kind = Kind {
        write: |_, writer| (0..1000).for_each(|number| writer.refuse(format!("thing {number}"))),
        ..copy_of_pet("Refusing")
    };
    assert_eq!(save(pet(Rule::Written(&REFUSING))).unwrap_err().len(), 200);
}

const fn copy_of_pet(name: &'static str) -> Kind {
    Kind { name, ..PET }
}

#[test]
fn a_page_of_a_browser_with_other_kinds_is_refused() {
    static OTHER_PET: Kind = Kind {
        fields: || vec![Field::new("height", Wire::Double)],
        ..copy_of_pet("Pet")
    };
    let file = save(anna()).unwrap();
    let refusal = |kinds: &[&'static Kind]| load::<Person>(&file, kinds).err().unwrap().to_string();
    assert_eq!(refusal(&[&PERSON]), "this browser does not have the kind (at Pet)");
    assert_eq!(refusal(&[&PERSON, &OTHER_PET]), "\"weight\" became \"height\" (at Pet)");
}

#[test]
fn no_two_kinds_of_a_page_have_one_name() {
    static OTHER_PET: Kind = copy_of_pet("Pet");
    let (anna, boris) = (person("Anna"), person("Boris"));
    anna.friends.borrow_mut().push(boris);
    anna.pet.set(Some(pet(Rule::Written(&PET))));
    boris.pet.set(Some(pet(Rule::Written(&OTHER_PET))));
    let refusals = save(anna).unwrap_err();
    assert_eq!(
        words(&refusals),
        ["two kinds are called Pet (at Person → friends → pet)"]
    );
    assert!(!refusals[0].is_temporary);
}

#[test]
fn a_kind_that_is_not_written_as_described_is_found() {
    static WITH_LESS: Kind = Kind {
        write: |_, writer| writer.write_double(4.5),
        ..copy_of_pet("With less")
    };
    static WITH_MORE: Kind = Kind {
        write: |_, writer| {
            writer.write_double(4.5);
            writer.write_boolean(false);
            writer.write_boolean(false);
        },
        ..copy_of_pet("With more")
    };
    let check = |kind: &'static Kind| {
        let file = save_unchecked(pet(Rule::Written(kind))).unwrap();
        check_descriptions(&file).unwrap_err().to_string()
    };
    assert_eq!(
        check(&WITH_LESS),
        "the file is damaged: it ends too early (at With less, owner)"
    );
    assert_eq!(
        check(&WITH_MORE),
        "its records are longer than they are described (at With more)"
    );
}

#[test]
fn a_page_that_its_kinds_refuse_is_not_loaded() {
    static WITH_MORE: Kind = Kind {
        write: |cell, writer| {
            // SAFETY: The cell is a pet.
            unsafe { (PET.write)(cell, writer) };
            writer.write_boolean(false);
        },
        ..copy_of_pet("Pet")
    };
    static WITH_AN_OWNER: Kind = Kind {
        after_load: |_, _| Err(Refusal::at("nobody owns it", "owner")),
        ..copy_of_pet("Pet")
    };
    let refusal = |saved_as: &'static Kind, loaded_as: &'static Kind| {
        let file = save_unchecked(pet(Rule::Written(saved_as))).unwrap();
        load::<Pet>(&file, &[loaded_as]).err().unwrap().to_string()
    };
    assert_eq!(
        refusal(&WITH_MORE, &PET),
        "the file is damaged: it has more bytes than its cells read (at Pet)"
    );
    assert_eq!(refusal(&PET, &WITH_AN_OWNER), "nobody owns it (at Pet, owner)");
}

#[test]
fn a_file_cannot_ask_for_more_cells_than_it_refers_to() {
    let page_with = |count: u64| {
        let mut file = ByteWriter::default();
        file.unsigned(1);
        file.name("Nothing");
        write_fields(&[], &mut file);
        file.unsigned(count);
        file.length_and_bytes(&[]);
        file.unsigned(0);
        Body::read(&file.bytes).map(drop)
    };
    assert_eq!(page_with(5), Ok(()));
    for count in [1000, u32::MAX.into()] {
        assert_eq!(
            page_with(count),
            Err(Refusal::damaged("it has more cells than references"))
        );
    }
}

#[test]
fn no_cells_are_made_without_enough_bytes_for_their_records() {
    let weight_of_first = |count: u64| {
        let mut file = ByteWriter::default();
        file.unsigned(1);
        file.name("Pet");
        write_fields(&(PET.fields)(), &mut file);
        file.unsigned(count);
        // Five pets without weight or owner.
        file.length_and_bytes(&[0; 5 * 9]);
        file.unsigned(1);
        Reference { kind: 0, index: 0 }.write(&mut file);
        load::<Pet>(&file.bytes, &[&PET])
            .map(|pet| pet.weight)
            .map_err(|refusal| refusal.to_string())
    };
    assert_eq!(weight_of_first(5), Ok(0.0));
    let refusal = "the file is damaged: it has more cells than bytes for them (at Pet)";
    assert_eq!(weight_of_first(6), Err(refusal.into()));
}

#[test]
fn no_damaged_file_does_harm() {
    let file = save(anna()).unwrap();
    for length in 0..file.len() {
        assert!(load_person(&file[..length]).is_err(), "{length}");
    }
    assert!(load_person(&[&file[..], &[0]].concat()).is_err());
    // A file with other bytes is refused, or it is the file of another page.
    let mut refused = 0;
    for position in 0..file.len() {
        for byte in 0..=u8::MAX {
            let mut file = file.clone();
            file[position] = byte;
            match load_person(&file) {
                Ok(page) => assert!(save(page).is_ok()),
                Err(_) => refused += 1,
            }
        }
    }
    assert!(refused > file.len() * 128, "{refused} of {}", file.len() * 256);
}
