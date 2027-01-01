/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the bytes of a saved page are.
//!
//! First come the kinds of cells that the page has, with these things of each:
//!
//! - its name,
//! - the names and the types of its fields,
//! - how many cells of it there are,
//! - how many bytes their records have, and the records: the fields of the first cell, then those of the next one.
//!
//! After the kinds come references to the cells that the page was reached from. A reference is two numbers: which of
//! the kinds the cell is of, and which cell of that kind it is.

use crate::Refusal;
use crate::stream::{ByteReader, ByteWriter};
use crate::wire::{Field, read_fields};

/// The whole body is in memory when it is written and when it is read.
pub(crate) const MAX_BODY_SIZE: usize = 1024 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Reference {
    pub kind: u32,
    pub index: u32,
}

impl Reference {
    pub fn write(self, output: &mut ByteWriter) {
        output.unsigned(self.kind.into());
        output.unsigned(self.index.into());
    }

    /// The reference may be to a cell that the file doesn't have.
    pub fn read(input: &mut ByteReader<'_>) -> Result<Self, Refusal> {
        Ok(Self {
            kind: input.index()?,
            index: input.index()?,
        })
    }
}

pub(crate) struct SavedKind<'a> {
    pub name: &'a str,
    pub fields: Vec<Field>,
    pub count: usize,
    pub records: ByteReader<'a>,
}

pub(crate) struct Body<'a> {
    pub kinds: Vec<SavedKind<'a>>,
    pub roots: Vec<Reference>,
}

impl<'a> Body<'a> {
    pub fn read(bytes: &'a [u8]) -> Result<Self, Refusal> {
        let mut input = ByteReader::new(bytes);
        let mut count_of_all_cells = 0;
        let kinds = (0..input.count()?).map(|_| {
            let kind = SavedKind {
                name: input.name()?,
                fields: read_fields(&mut input)?,
                count: input.index()? as usize,
                records: ByteReader::new(input.length_and_bytes()?),
            };
            // NB: The records of cells without fields have no bytes, but something refers to each cell.
            count_of_all_cells += kind.count;
            if count_of_all_cells > bytes.len() {
                return Err(Refusal::damaged("it has more cells than references"));
            }
            Ok(kind)
        });
        let kinds = kinds.collect::<Result<_, _>>()?;
        let roots = (0..input.count()?).map(|_| Reference::read(&mut input));
        let roots = roots.collect::<Result<_, _>>()?;
        if !input.is_at_end() {
            return Err(Refusal::damaged("something comes after its end"));
        }
        Ok(Self { kinds, roots })
    }
}

/// Goes through the records by nothing but what the file says of them. A test that saves something can find out with
/// this whether the description of each kind is what its cells are really written as.
pub fn check_descriptions(bytes: &[u8]) -> Result<(), Refusal> {
    for mut kind in Body::read(bytes)?.kinds {
        for _ in 0..kind.count {
            for field in &kind.fields {
                let result = field.wire.skip(&mut kind.records);
                result.map_err(|refusal| Refusal::at(refusal.what, &format!("{}, {}", kind.name, field.name)))?;
            }
        }
        if !kind.records.is_at_end() {
            return Err(Refusal::at("its records are longer than they are described", kind.name));
        }
    }
    Ok(())
}
