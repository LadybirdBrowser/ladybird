/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Saves cells with everything that they lead to.
//!
//! Cells refer to each other in any way, also in circles. So where a record would have another cell, it has a
//! reference, and the other cell gets a record of its own. The writer begins with some cells and goes on until every
//! cell that it met has its record. A cell gets its number when the writer meets it first, and the records of a kind
//! are in the order of these numbers. Nothing depends on where a cell is in memory, so the same page always gives the
//! same file.
//!
//! Some cells hold others only as long as something else leads to a third one, such as a WeakMap the value of each of its
//! keys. They get their records last, when it is known what the page leads to without them.
//!
//! Not everything can be saved, such as what is in the middle of something. The writer then goes on without writing a
//! file, to find everything else that is in the way, and says of each thing how the page leads to it.

use core::ffi::c_void;
use core::hash::BuildHasherDefault;
use std::borrow::Cow;
use std::collections::HashMap;

use ak::{FastHasher, Utf16StringUnits};
use libgc_api::DefersCollections;

use crate::Refusal;
use crate::body::{MAX_BODY_SIZE, Reference};
use crate::kind::{AnyCell, Kind, Rule};
use crate::stream::{ByteWriter, size_of_text};
use crate::wire::write_fields;

/// What the crate that defines the cells says about them.
///
/// # Safety
///
/// A kind that rule_of() gives has to be the one of the cell.
pub unsafe trait Cells {
    /// # Safety
    ///
    /// The cell has to be one of the crate's, and there has to be something in it.
    unsafe fn rule_of(&self, cell: AnyCell) -> Rule;

    /// Called once every cell that the writer met has its record, to refuse the page for others that it would lose.
    fn refuse_what_was_not_met(&self, _: &mut Writer<'_>) {}
}

/// A cell that the writer met.
#[derive(Clone, Copy)]
struct Met {
    cell: AnyCell,
    /// The cell whose record led to it first, or none for a root.
    by: Option<Reference>,
}

struct Section {
    kind: &'static Kind,
    cells: Vec<Met>,
    records: ByteWriter,
    count_of_records: usize,
    /// How many of the cells were asked what they hold weakly.
    count_of_trials: usize,
}

impl Section {
    fn has_cells_to_write(&self, holds_weakly: bool) -> bool {
        self.kind.holds_weakly == holds_weakly && self.count_of_records < self.cells.len()
    }
}

/// What a path has for one cell on the way.
type Step = Cow<'static, str>;

/// While a record is written once more to find out which of its fields leads to a cell.
struct Search {
    target: Option<AnyCell>,
    found: Option<Vec<Step>>,
    name_of_cell: Option<String>,
}

pub struct Writer<'a> {
    _deferral: &'a dyn DefersCollections,
    /// What the kinds know of the page that is saved. Only their crate knows its type.
    pub vm: *const c_void,
    cells: &'a dyn Cells,
    output: ByteWriter,
    sections: Vec<Section>,
    references: HashMap<AnyCell, Reference, BuildHasherDefault<FastHasher>>,
    /// The cell whose record is being written, and the field of it, after those that it is in.
    writing: Option<Reference>,
    current_field: Vec<Step>,
    count_of_outer_fields: usize,
    search: Option<Search>,
    /// What cells hold weakly until something leads to a key that nothing led to yet, by that key.
    held_for_unmet_keys: HashMap<AnyCell, Vec<Met>, BuildHasherDefault<FastHasher>>,
    /// What was among these until the writer met the key.
    held_for_met_keys: Vec<Met>,
    /// Whether what is written goes to nowhere, as this only finds out what a cell holds weakly.
    is_trial: bool,
    refusals: Vec<Refusal>,
}

// SAFETY: A writer can't outlive the deferral that it was made with.
unsafe impl DefersCollections for Writer<'_> {}

/// More than anybody reads.
const MOST_REFUSALS: usize = 200;
const LONGEST_PATH: usize = 40;

impl<'a> Writer<'a> {
    pub fn new(deferral: &'a dyn DefersCollections, vm: *const c_void, cells: &'a dyn Cells) -> Self {
        Self {
            _deferral: deferral,
            vm,
            cells,
            output: ByteWriter::default(),
            sections: Vec::new(),
            references: HashMap::default(),
            writing: None,
            current_field: Vec::new(),
            count_of_outer_fields: 0,
            search: None,
            held_for_unmet_keys: HashMap::default(),
            held_for_met_keys: Vec::new(),
            is_trial: false,
            refusals: Vec::new(),
        }
    }

    /// The bytes of a page that has everything the roots lead to, or everything that keeps it from being saved.
    ///
    /// # Safety
    ///
    /// The roots have to be cells that `cells` knows, `vm` has to be what the kinds take it for, and no script may run
    /// meanwhile.
    pub unsafe fn write(mut self, roots: &[AnyCell]) -> Result<Vec<u8>, Vec<Refusal>> {
        // SAFETY: The caller says that the roots are cells.
        let roots = roots.iter().filter_map(|&root| unsafe { self.reference_to(root) });
        let roots: Vec<_> = roots.collect();
        self.write_records_of_kinds(false);
        while self.follow_what_is_held_weakly() {
            self.write_records_of_kinds(false);
        }
        self.write_records_of_kinds(true);
        self.writing = None;
        self.current_field.clear();
        let cells = self.cells;
        cells.refuse_what_was_not_met(&mut self);
        let fields: Vec<_> = self.sections.iter().map(|section| (section.kind.fields)()).collect();
        for (section, fields) in self.sections.iter().zip(&fields) {
            if let Some(field) = fields.iter().find(|field| field.wire.is_too_deep_to_read()) {
                let refusal = Refusal::at("a type nests too deeply", &field.name);
                self.refusals.push(refusal.in_kind(section.kind));
            }
        }
        if !self.refusals.is_empty() {
            return Err(self.refusals);
        }

        let mut file = ByteWriter::default();
        file.unsigned(self.sections.len() as u64);
        for (section, fields) in self.sections.iter().zip(&fields) {
            file.name(section.kind.name);
            write_fields(fields, &mut file);
            file.unsigned(section.cells.len() as u64);
            file.length_and_bytes(&section.records.bytes);
        }
        file.unsigned(roots.len() as u64);
        roots.iter().for_each(|root| root.write(&mut file));
        Ok(file.bytes)
    }

    fn write_records_of_kinds(&mut self, holds_weakly: bool) {
        let has_cells_to_write = |section: &Section| section.has_cells_to_write(holds_weakly);
        while let Some(place) = self.sections.iter().position(has_cells_to_write) {
            while has_cells_to_write(&self.sections[place]) {
                self.write_record(place);
            }
        }
    }

    /// Meets what a cell holds for keys that were met. False if there is no more of that.
    fn follow_what_is_held_weakly(&mut self) -> bool {
        // NB: What is in the way is reported as the records are written.
        self.is_trial = true;
        let has_cells_to_ask =
            |section: &Section| section.kind.holds_weakly && section.count_of_trials < section.cells.len();
        let has_followed = if let Some(Met { cell, by }) = self.held_for_met_keys.pop() {
            self.writing = by;
            // SAFETY: hold_while_key_lives() was given a cell.
            unsafe { self.reference_to(cell) };
            true
        } else if let Some(place) = self.sections.iter().position(has_cells_to_ask) {
            let section = &mut self.sections[place];
            let (kind, index) = (section.kind, section.count_of_trials);
            let Met { cell, .. } = section.cells[index];
            section.count_of_trials += 1;
            self.writing = Some(Reference {
                kind: place as u32,
                index: index as u32,
            });
            // SAFETY: As in write_record().
            unsafe { (kind.write)(cell, self) };
            self.output = ByteWriter::default();
            true
        } else {
            false
        };
        self.writing = None;
        self.is_trial = false;
        has_followed
    }

    /// Writes the record of the next cell of a kind.
    fn write_record(&mut self, place: usize) {
        let section = &mut self.sections[place];
        let (index, kind) = (section.count_of_records, section.kind);
        let Met { cell, .. } = section.cells[index];
        section.count_of_records += 1;
        self.writing = Some(Reference {
            kind: place as u32,
            index: index as u32,
        });
        self.current_field.clear();
        core::mem::swap(&mut self.output, &mut self.sections[place].records);
        // SAFETY: rule_of() gave the kind of the cell.
        unsafe { (kind.write)(cell, self) };
        core::mem::swap(&mut self.output, &mut self.sections[place].records);
        self.writing = None;
    }

    // What the functions of a kind call.

    /// Says which field follows, which is where the page leads to what is in it.
    #[inline]
    pub fn enter_field(&mut self, name: &'static str) {
        self.enter(Cow::Borrowed(name));
    }

    /// Says which entry of the field follows, where a path had better have that than the field: the page leads through
    /// an object by the key of a property. Only a refusal needs the name.
    #[inline]
    pub fn enter_entry(&mut self, name: impl FnOnce() -> String) {
        if self.search.is_some() {
            self.enter(Cow::Owned(name()));
        }
    }

    fn enter(&mut self, step: Step) {
        self.current_field.truncate(self.count_of_outer_fields);
        self.current_field.push(step);
    }

    /// Has the fields that `write` enters be within the current one, for a value with fields of its own.
    #[inline]
    pub fn write_inner_fields(&mut self, write: impl FnOnce(&mut Self)) {
        let count = core::mem::replace(&mut self.count_of_outer_fields, self.current_field.len());
        write(self);
        self.current_field.truncate(self.count_of_outer_fields);
        self.count_of_outer_fields = count;
    }

    /// Says what the cell itself is called, for a path that starts with it. Otherwise that has the name of its kind.
    #[inline]
    pub fn name_cell(&mut self, name: impl FnOnce() -> String) {
        if let Some(search) = &mut self.search {
            search.name_of_cell = Some(name());
        }
    }

    pub fn write_boolean(&mut self, value: bool) {
        self.output.boolean(value);
    }

    pub fn write_unsigned(&mut self, value: u64) {
        self.output.unsigned(value);
    }

    pub fn write_signed(&mut self, value: i64) {
        self.output.signed(value);
    }

    pub fn write_double(&mut self, value: f64) {
        self.output.double(value);
    }

    pub fn write_text(&mut self, text: Utf16StringUnits<'_>) {
        if self.has_space_for(size_of_text(text)) {
            self.output.text(text);
        }
    }

    pub fn write_bytes(&mut self, bytes: &[u8]) {
        if self.has_space_for(bytes.len()) {
            self.output.length_and_bytes(bytes);
        }
    }

    /// Refuses what no file can have before it is copied, as there may be no memory for that.
    pub fn has_space_for(&mut self, length: usize) -> bool {
        let has_space = self.output.bytes.len() + length <= MAX_BODY_SIZE;
        if !has_space {
            self.refuse("more data than a file can have");
        }
        has_space
    }

    /// # Safety
    ///
    /// The cell has to be one that the writer's `cells` knows.
    pub unsafe fn write_reference(&mut self, cell: AnyCell) {
        if let Some(search) = &mut self.search {
            if search.target == Some(cell) {
                search.found.get_or_insert_with(|| self.current_field.clone());
            }
            return;
        }
        // SAFETY: The caller says that it is a cell.
        if let Some(reference) = unsafe { self.reference_to(cell) } {
            reference.write(&mut self.output);
        }
    }

    /// The place that the cell has among all in the file, for a kind that holds cells weakly. None if nothing that is
    /// known by now leads to the cell.
    pub fn place_of(&self, cell: AnyCell) -> Option<(u32, u32)> {
        self.references
            .get(&cell)
            .map(|reference| (reference.kind, reference.index))
    }

    /// Has the page lead to `held` as soon as something else leads to `key`, which has no place by now. A kind that holds
    /// cells weakly says this about all that it leaves out of a record.
    ///
    /// # Safety
    ///
    /// As for write_reference().
    pub unsafe fn hold_while_key_lives(&mut self, key: AnyCell, held: AnyCell) {
        if self.is_trial {
            self.held_for_unmet_keys.entry(key).or_default().push(Met {
                cell: held,
                by: self.writing,
            });
        }
    }

    /// Notes what keeps the page from being saved.
    pub fn refuse(&mut self, what: impl Into<String>) {
        self.refuse_because_of(what.into(), None, false);
    }

    /// The same for something that is mostly over a little later, so that it is worth trying again.
    pub fn refuse_for_now(&mut self, what: impl Into<String>) {
        self.refuse_because_of(what.into(), None, true);
    }

    /// `cell` is the one that can't be saved, if it is a cell and not what is being written.
    fn refuse_because_of(&mut self, what: String, cell: Option<AnyCell>, is_temporary: bool) {
        if self.search.is_some() || self.is_trial {
            return;
        }
        if let Some(known) = self.refusals.iter_mut().find(|refusal| refusal.what == what) {
            known.times += 1;
            known.is_temporary &= is_temporary;
        } else if self.refusals.len() < MOST_REFUSALS {
            let path = self.path_to(cell);
            self.refusals.push(Refusal {
                is_temporary,
                ..Refusal::at(what, &path)
            });
        }
    }

    /// The number of a cell, which it gets now if the writer meets it for the first time. None if it can't be saved.
    ///
    /// # Safety
    ///
    /// As for write_reference().
    unsafe fn reference_to(&mut self, cell: AnyCell) -> Option<Reference> {
        if let Some(&reference) = self.references.get(&cell) {
            return Some(reference);
        }
        // SAFETY: The caller says that it is a cell.
        let kind = match unsafe { self.cells.rule_of(cell) } {
            Rule::Written(kind) => kind,
            Rule::WaitedFor(what) => {
                self.refuse_because_of(what.into(), Some(cell), true);
                return None;
            }
            Rule::Refused(what) => {
                self.refuse_because_of(what.into(), Some(cell), false);
                return None;
            }
        };
        let known = self.sections.iter().position(|section| section.kind == kind);
        if known.is_none() && self.sections.iter().any(|section| section.kind.name == kind.name) {
            self.refuse(format!("two kinds are called {}", kind.name));
            return None;
        }
        let place = known.unwrap_or_else(|| {
            self.sections.push(Section {
                kind,
                cells: Vec::new(),
                records: ByteWriter::default(),
                count_of_records: 0,
                count_of_trials: 0,
            });
            self.sections.len() - 1
        });
        let cells = &mut self.sections[place].cells;
        let reference = Reference {
            kind: place as u32,
            index: u32::try_from(cells.len()).expect("a heap has room for fewer than 2^32 cells"),
        };
        cells.push(Met { cell, by: self.writing });
        self.references.insert(cell, reference);
        self.held_for_met_keys
            .extend(self.held_for_unmet_keys.remove(&cell).into_iter().flatten());
        Some(reference)
    }

    /// The fields that lead from a root to `cell`, such as "Document → listeners → callback", or to the field that is
    /// being written.
    fn path_to(&mut self, cell: Option<AnyCell>) -> String {
        let mut path = match (cell, self.writing) {
            (Some(cell), Some(by)) => self.field_that_leads_to(cell, by),
            _ => self.current_field.clone(),
        };
        path.reverse();
        let mut at = self.writing;
        while let Some(reference) = at.filter(|_| path.len() < LONGEST_PATH) {
            let section = &self.sections[reference.kind as usize];
            let (name_of_kind, Met { cell, by }) = (section.kind.name, section.cells[reference.index as usize]);
            match by {
                Some(by) => path.extend(self.field_that_leads_to(cell, by).into_iter().rev()),
                None => {
                    let name = self.search(None, reference).name_of_cell;
                    path.push(name.map_or(Cow::Borrowed(name_of_kind), Cow::Owned));
                }
            }
            at = by;
        }
        if at.is_some() {
            path.push(Cow::Borrowed("…"));
        }
        path.reverse();
        path.join(" → ")
    }

    fn field_that_leads_to(&mut self, target: AnyCell, from: Reference) -> Vec<Step> {
        let found = self.search(Some(target), from).found;
        found.unwrap_or_else(|| vec![Cow::Borrowed("?")])
    }

    /// NB: Almost nobody asks, so the writer doesn't keep the field for each cell, but writes the record again, to
    /// nowhere.
    fn search(&mut self, target: Option<AnyCell>, from: Reference) -> Search {
        let section = &self.sections[from.kind as usize];
        let (kind, Met { cell, .. }) = (section.kind, section.cells[from.index as usize]);
        self.search = Some(Search {
            target,
            found: None,
            name_of_cell: None,
        });
        let (output, field) = (
            core::mem::take(&mut self.output),
            core::mem::take(&mut self.current_field),
        );
        let count_of_outer_fields = core::mem::take(&mut self.count_of_outer_fields);
        // SAFETY: As in write_record().
        unsafe { (kind.write)(cell, self) };
        (self.output, self.current_field, self.count_of_outer_fields) = (output, field, count_of_outer_fields);
        self.search.take().expect("writing a record doesn't end the search")
    }
}
