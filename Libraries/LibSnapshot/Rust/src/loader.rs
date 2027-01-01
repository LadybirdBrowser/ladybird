/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Makes the cells of a saved page again.
//!
//! This takes four steps. First the loader compares how the file describes its kinds with how this browser does, and
//! goes no further if anything differs. Then it makes every cell, so that each has an address before something refers
//! to it. Then it reads the records, which give the cells their state. Last, each cell can work out what the file
//! doesn't have.
//!
//! A file can be damaged although it is sealed, if only by an error in what wrote it. So nothing in it is taken for
//! granted: a length is compared with the bytes that are there, and a reference with the cells that were made. Only the
//! code that reads a field knows which kinds of cells the field can have, so it gets the kind along with each cell.

use core::ffi::c_void;

use ak::Utf16String;
use libgc_api::DefersCollections;

use crate::Refusal;
use crate::body::{Body, Reference};
use crate::kind::{AnyCell, Kind};
use crate::stream::ByteReader;
use crate::wire::{difference_of_fields, fewest_bytes_of_fields};

struct Section<'a> {
    kind: &'static Kind,
    count: usize,
    records: ByteReader<'a>,
    cells: Vec<AnyCell>,
}

pub struct Loader<'a> {
    _deferral: &'a dyn DefersCollections,
    /// What the kinds make their cells in, such as a virtual machine with a heap, and what they know of the page so far.
    /// Only their crate knows its type.
    pub vm: *const c_void,
    input: ByteReader<'a>,
    sections: Vec<Section<'a>>,
    roots: Vec<Reference>,
}

// SAFETY: A loader can't outlive the deferral that it was made with.
unsafe impl DefersCollections for Loader<'_> {}

impl<'a> Loader<'a> {
    /// Compares the kinds of a page with those of this browser, which `find_kind` finds by their names. Nothing is made
    /// yet.
    pub fn new(
        deferral: &'a dyn DefersCollections,
        vm: *const c_void,
        page: &'a [u8],
        find_kind: &dyn Fn(&str) -> Option<&'static Kind>,
    ) -> Result<Self, Refusal> {
        let Body { kinds, roots } = Body::read(page)?;
        let sections = kinds.into_iter().map(|saved| {
            let kind = find_kind(saved.name);
            let kind = kind.ok_or_else(|| Refusal::at("this browser does not have the kind", saved.name))?;
            if let Some(difference) = difference_of_fields(kind.name, &saved.fields, &(kind.fields)()) {
                return Err(difference);
            }
            // NB: All cells are made before the first record is read, which is too late to find this out.
            if saved.count.saturating_mul(fewest_bytes_of_fields(&saved.fields)) > saved.records.remaining() {
                return Err(Refusal::damaged("it has more cells than bytes for them").in_kind(kind));
            }
            Ok(Section {
                kind,
                count: saved.count,
                records: saved.records,
                cells: Vec::new(),
            })
        });
        Ok(Self {
            _deferral: deferral,
            vm,
            input: ByteReader::default(),
            sections: sections.collect::<Result<_, _>>()?,
            roots,
        })
    }

    /// Makes all cells, gives them their state, and returns those that the page was reached from.
    ///
    /// # Safety
    ///
    /// `vm` has to be what the kinds take it for, each kind has to make the cells that its other functions take, and no
    /// script may run meanwhile. After an error there are cells without state on the heap, so nothing may use that heap
    /// again. A process that loads a page ends then.
    pub unsafe fn load(mut self) -> Result<Vec<(AnyCell, &'static Kind)>, Refusal> {
        for place in 0..self.sections.len() {
            let (kind, count) = (self.sections[place].kind, self.sections[place].count);
            for _ in 0..count {
                // SAFETY: The caller says that `vm` is what the kind takes it for.
                let cell = unsafe { (kind.make)(&mut self) }.map_err(|refusal| refusal.in_kind(kind))?;
                self.sections[place].cells.push(cell);
            }
        }
        for place in 0..self.sections.len() {
            let kind = self.sections[place].kind;
            self.input = self.sections[place].records;
            self.for_each_cell(place, kind.read)?;
            if !self.input.is_at_end() {
                return Err(Refusal::damaged("it has more bytes than its cells read").in_kind(kind));
            }
        }
        for place in 0..self.sections.len() {
            self.for_each_cell(place, self.sections[place].kind.after_load)?;
        }
        self.roots.iter().map(|&root| self.cell_at(root)).collect()
    }

    fn for_each_cell(
        &mut self,
        place: usize,
        function: unsafe fn(AnyCell, &mut Self) -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        let kind = self.sections[place].kind;
        for index in 0..self.sections[place].count {
            // SAFETY: The function is one of the kind that made the cell.
            unsafe { function(self.sections[place].cells[index], self) }.map_err(|refusal| refusal.in_kind(kind))?;
        }
        Ok(())
    }

    fn cell_at(&self, reference: Reference) -> Result<(AnyCell, &'static Kind), Refusal> {
        let section = self.sections.get(reference.kind as usize);
        let cell = section.and_then(|section| Some((*section.cells.get(reference.index as usize)?, section.kind)));
        cell.ok_or_else(|| Refusal::damaged("a reference is out of bounds"))
    }

    // What the functions of a kind call.

    pub fn read_boolean(&mut self) -> Result<bool, Refusal> {
        self.input.boolean()
    }

    pub fn read_unsigned(&mut self) -> Result<u64, Refusal> {
        self.input.unsigned()
    }

    pub fn read_signed(&mut self) -> Result<i64, Refusal> {
        self.input.signed()
    }

    /// Which one of some things it is.
    pub fn read_index(&mut self) -> Result<u32, Refusal> {
        self.input.index()
    }

    /// How many elements of a list follow.
    pub fn read_count(&mut self) -> Result<usize, Refusal> {
        self.input.count()
    }

    pub fn read_double(&mut self) -> Result<f64, Refusal> {
        self.input.double()
    }

    pub fn read_text(&mut self) -> Result<Utf16String, Refusal> {
        self.input.text()
    }

    pub fn read_bytes(&mut self) -> Result<&'a [u8], Refusal> {
        self.input.length_and_bytes()
    }

    /// A cell and its kind, which the caller has to compare with what it has room for. The cell may not have its state
    /// yet.
    pub fn read_reference(&mut self) -> Result<(AnyCell, &'static Kind), Refusal> {
        let reference = Reference::read(&mut self.input)?;
        self.cell_at(reference)
    }
}
