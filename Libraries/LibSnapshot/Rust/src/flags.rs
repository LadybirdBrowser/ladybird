/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Words of flags. A word is one field with many meanings, so each flag says for itself what becomes of it.

use core::cell::Cell;

use crate::{Field, Loader, Refusal, SnapshotField, Wire, Writer};

/// The flags of a word. `#[derive(SnapshotFlags)]` implements this for an enum with a variant for each of them, which
/// says what becomes of it.
pub trait SnapshotFlags {
    type Word: Copy + Into<u64> + TryFrom<u64>;
    const FLAGS: &'static [Flag];
}

pub struct Flag {
    bit: u64,
    answer: AnswerOfFlag,
}

pub enum AnswerOfFlag {
    /// A SavedFlags of the word has it, under this name.
    Written(&'static str),
    LeftOut,
    WaitedFor(&'static str),
    Refused(&'static str),
}

impl Flag {
    pub const fn new(bit: u64, answer: AnswerOfFlag) -> Self {
        assert!(bit.is_power_of_two(), "a flag has one bit of the word");
        Self { bit, answer }
    }
}

/// For a word that no record has.
pub const fn assert_that_no_file_has_any<F: SnapshotFlags>() {
    let mut index = 0;
    while index < F::FLAGS.len() {
        assert!(
            !matches!(F::FLAGS[index].answer, AnswerOfFlag::Written(_)),
            "files have some of these flags, so a record needs the word: say `in_part = Record::field`, and have this \
             field be a SavedFlags"
        );
        index += 1;
    }
}

/// Refuses the page for each flag that is set although no page can be saved with it, or although nothing says what
/// becomes of it.
pub fn refuse_what_files_lack<F: SnapshotFlags>(word: F::Word, writer: &mut Writer<'_>) {
    let mut unknown = word.into();
    for flag in F::FLAGS.iter().filter(|flag| word.into() & flag.bit != 0) {
        unknown &= !flag.bit;
        match flag.answer {
            AnswerOfFlag::Written(_) | AnswerOfFlag::LeftOut => {}
            AnswerOfFlag::WaitedFor(name) => writer.refuse_for_now(name),
            AnswerOfFlag::Refused(name) => writer.refuse(name),
        }
    }
    if unknown != 0 {
        let flags = core::any::type_name::<F>();
        writer.refuse(format!("flags that {flags} does not have: {unknown:#b}"));
    }
}

fn flags_in_files<F: SnapshotFlags>() -> impl Iterator<Item = (u64, &'static str)> {
    F::FLAGS.iter().filter_map(|flag| match flag.answer {
        AnswerOfFlag::Written(name) => Some((flag.bit, name)),
        _ => None,
    })
}

/// A word in a record, which has those of its flags that have a name in files. Writing it refuses a page as
/// refuse_what_files_lack() does.
pub struct SavedFlags<F: SnapshotFlags>(F::Word);

impl<F: SnapshotFlags> SavedFlags<F> {
    pub fn new(word: F::Word) -> Self {
        Self(word)
    }

    /// Gives a word of a loaded page the flags that the file has, and leaves the others as they are.
    pub fn put_into(&self, word: &Cell<F::Word>) {
        let in_files = flags_in_files::<F>().fold(0, |bits, (bit, _)| bits | bit);
        word.set(Self::word(word.get().into() & !in_files | self.0.into() & in_files));
    }

    fn word(bits: u64) -> F::Word {
        F::Word::try_from(bits).unwrap_or_else(|_| unreachable!("each flag is a bit of the word"))
    }
}

impl<F: SnapshotFlags> SnapshotField for SavedFlags<F> {
    fn wire() -> Wire {
        let fields = flags_in_files::<F>().map(|(_, name)| Field::new(name, Wire::Boolean));
        Wire::Record(fields.collect())
    }

    fn write(&self, writer: &mut Writer<'_>) {
        refuse_what_files_lack::<F>(self.0, writer);
        flags_in_files::<F>().for_each(|(bit, _)| writer.write_boolean(self.0.into() & bit != 0));
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let mut bits = 0;
        for (bit, _) in flags_in_files::<F>() {
            if loader.read_boolean()? {
                bits |= bit;
            }
        }
        Ok(Self(Self::word(bits)))
    }
}
