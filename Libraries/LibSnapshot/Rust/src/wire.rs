/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The types of values in a file, which the file has beside the values.
//!
//! The bytes of a value don't say what they are. A browser that reads them as something else would bring back a page
//! that never was, without noticing. So a file describes its types, and a browser refuses one that it would describe in
//! any other way, as after an update. Tools and tests can go through a file by its descriptions alone, without knowing
//! the types of the browser.

use core::fmt::{self, Display, Formatter};

use crate::Refusal;
use crate::body::Reference;
use crate::stream::{ByteReader, ByteWriter};

/// The type of a value. It doesn't depend on what the value is in memory: a list may be a Vec or a VecDeque.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wire {
    Boolean,
    Unsigned,
    Signed,
    Double,
    Text,
    Bytes,
    /// An object of the file, of any kind.
    Reference,
    Optional(Box<Wire>),
    List(Box<Wire>),
    /// All of some fields, one after the other.
    Record(Vec<Field>),
    /// One of some choices, after the number of the one that it is.
    Choice(Vec<Field>),
}

/// A field of a record, or one of some choices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub wire: Wire,
}

impl Field {
    pub fn new(name: impl Into<String>, wire: Wire) -> Self {
        Self {
            name: name.into(),
            wire,
        }
    }
}

/// Reading a description calls itself for each type within another, and the stack has an end.
const DEEPEST_WIRE: u32 = 16;

impl Wire {
    /// The type of a choice that has no value of its own.
    pub const NOTHING: Self = Self::Record(Vec::new());

    pub fn optional(wire: Self) -> Self {
        Self::Optional(Box::new(wire))
    }

    pub fn list(wire: Self) -> Self {
        assert!(
            wire.fewest_bytes() > 0,
            "the length of a list has to be limited by its bytes"
        );
        Self::List(Box::new(wire))
    }

    /// Every value of the type takes at least this many bytes.
    pub fn fewest_bytes(&self) -> usize {
        match self {
            Self::Double => size_of::<f64>(),
            Self::Reference => 2,
            Self::Record(fields) => fewest_bytes_of_fields(fields),
            _ => 1,
        }
    }

    /// How many types are within each other in it, apart from itself.
    fn depth(&self) -> u32 {
        match self {
            Self::Optional(of) | Self::List(of) => 1 + of.depth(),
            Self::Record(fields) | Self::Choice(fields) => {
                fields.iter().map(|field| 1 + field.wire.depth()).max().unwrap_or(0)
            }
            _ => 0,
        }
    }

    pub(crate) fn is_too_deep_to_read(&self) -> bool {
        self.depth() > DEEPEST_WIRE
    }

    pub fn write(&self, output: &mut ByteWriter) {
        output.byte(match self {
            Self::Boolean => 0,
            Self::Unsigned => 1,
            Self::Signed => 2,
            Self::Double => 3,
            Self::Text => 4,
            Self::Bytes => 5,
            Self::Optional(_) => 6,
            Self::List(_) => 7,
            Self::Record(_) => 8,
            Self::Choice(_) => 9,
            Self::Reference => 10,
        });
        match self {
            Self::Optional(of) | Self::List(of) => of.write(output),
            Self::Record(fields) | Self::Choice(fields) => write_fields(fields, output),
            _ => {}
        }
    }

    pub fn read(input: &mut ByteReader<'_>) -> Result<Self, Refusal> {
        Self::read_at_depth(input, 0)
    }

    fn read_at_depth(input: &mut ByteReader<'_>, depth: u32) -> Result<Self, Refusal> {
        if depth > DEEPEST_WIRE {
            return Err(Refusal::damaged("a type nests too deeply"));
        }
        let inner = |input: &mut ByteReader<'_>| Self::read_at_depth(input, depth + 1).map(Box::new);
        Ok(match input.byte()? {
            0 => Self::Boolean,
            1 => Self::Unsigned,
            2 => Self::Signed,
            3 => Self::Double,
            4 => Self::Text,
            5 => Self::Bytes,
            6 => Self::Optional(inner(input)?),
            7 => match inner(input)? {
                of if of.fewest_bytes() == 0 => return Err(Refusal::damaged("nothing limits the length of a list")),
                of => Self::List(of),
            },
            8 => Self::Record(read_fields_at_depth(input, depth + 1)?),
            9 => Self::Choice(read_fields_at_depth(input, depth + 1)?),
            10 => Self::Reference,
            _ => return Err(Refusal::damaged("a type is unknown")),
        })
    }

    /// Goes past a value of the type, or says why there is none.
    pub fn skip(&self, input: &mut ByteReader<'_>) -> Result<(), Refusal> {
        match self {
            Self::Boolean => input.boolean().map(drop),
            Self::Unsigned | Self::Signed => input.unsigned().map(drop),
            Self::Double => input.double().map(drop),
            Self::Text => input.text_bytes().map(drop),
            Self::Bytes => input.length_and_bytes().map(drop),
            Self::Reference => Reference::read(input).map(drop),
            Self::Optional(of) => match input.boolean()? {
                true => of.skip(input),
                false => Ok(()),
            },
            Self::List(of) => (0..input.count()?).try_for_each(|_| of.skip(input)),
            Self::Record(fields) => fields.iter().try_for_each(|field| field.wire.skip(input)),
            Self::Choice(choices) => {
                let choice = choices.get(input.index()? as usize);
                choice.ok_or_else(Refusal::unknown_choice)?.wire.skip(input)
            }
        }
    }
}

pub fn fewest_bytes_of_fields(fields: &[Field]) -> usize {
    fields.iter().map(|field| field.wire.fewest_bytes()).sum()
}

pub fn write_fields(fields: &[Field], output: &mut ByteWriter) {
    output.unsigned(fields.len() as u64);
    for field in fields {
        output.name(&field.name);
        field.wire.write(output);
    }
}

pub fn read_fields(input: &mut ByteReader<'_>) -> Result<Vec<Field>, Refusal> {
    read_fields_at_depth(input, 0)
}

fn read_fields_at_depth(input: &mut ByteReader<'_>, depth: u32) -> Result<Vec<Field>, Refusal> {
    let field = |input: &mut ByteReader<'_>| Ok(Field::new(input.name()?, Wire::read_at_depth(input, depth)?));
    (0..input.count()?).map(|_| field(input)).collect()
}

/// The first thing that a file describes otherwise than this browser, which has `own` in the place of `saved`.
pub fn difference(path: &str, saved: &Wire, own: &Wire) -> Option<Refusal> {
    match (saved, own) {
        (Wire::Optional(saved), Wire::Optional(own)) | (Wire::List(saved), Wire::List(own)) => {
            difference(path, saved, own)
        }
        (Wire::Record(saved), Wire::Record(own)) | (Wire::Choice(saved), Wire::Choice(own)) => {
            difference_of_fields(path, saved, own)
        }
        _ => (saved != own).then(|| Refusal::at(format!("{saved} became {own}"), path)),
    }
}

/// The same for fields. Their order counts as well, as a file has them one after the other, without their names.
pub fn difference_of_fields(path: &str, saved: &[Field], own: &[Field]) -> Option<Refusal> {
    match saved.iter().zip(own).find(|(saved, own)| saved != own) {
        Some((saved, own)) if saved.name == own.name => {
            difference(&format!("{path}, {}", own.name), &saved.wire, &own.wire)
        }
        Some((saved, own)) => Some(Refusal::at(format!("\"{}\" became \"{}\"", saved.name, own.name), path)),
        None => (saved.len() != own.len())
            .then(|| Refusal::at(format!("{} fields became {}", saved.len(), own.len()), path)),
    }
}

impl Display for Wire {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let (fields, separator) = match self {
            Self::Boolean => return formatter.write_str("boolean"),
            Self::Unsigned => return formatter.write_str("unsigned"),
            Self::Signed => return formatter.write_str("signed"),
            Self::Double => return formatter.write_str("double"),
            Self::Text => return formatter.write_str("text"),
            Self::Bytes => return formatter.write_str("bytes"),
            Self::Reference => return formatter.write_str("reference"),
            Self::Optional(of) => return write!(formatter, "optional {of}"),
            Self::List(of) => return write!(formatter, "list of {of}"),
            Self::Record(fields) => (fields, ", "),
            Self::Choice(fields) => {
                formatter.write_str("one of ")?;
                (fields, " | ")
            }
        };
        formatter.write_str("(")?;
        for (index, Field { name, wire }) in fields.iter().enumerate() {
            let before = if index == 0 { "" } else { separator };
            match matches!(self, Self::Choice(_)) && *wire == Self::NOTHING {
                true => write!(formatter, "{before}{name}")?,
                false => write!(formatter, "{before}{name}: {wire}")?,
            }
        }
        formatter.write_str(")")
    }
}

#[cfg(test)]
mod tests;
