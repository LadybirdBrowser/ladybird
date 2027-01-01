/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A heap for the tests, whose cells know their kind.

use core::ops::Deref;
use core::ptr::NonNull;
use std::sync::Mutex;

use libgc_api::DefersCollections;

use crate::body::check_descriptions;
use crate::{AnyCell, Cells, Kind, Loader, Refusal, Rule, SnapshotField, Wire, Writer};

/// Its cells stay forever, as those that have no state can't be dropped. It knows them so that a leak checker does.
pub struct TestHeap(Mutex<Vec<usize>>);

pub static HEAP: TestHeap = TestHeap(Mutex::new(Vec::new()));

// SAFETY: Nothing is ever collected.
unsafe impl DefersCollections for TestHeap {}

impl TestHeap {
    /// Room for a cell, which is all zeros.
    pub fn allocate<T>(&self) -> NonNull<T> {
        let storage = NonNull::from(Box::leak(Box::<T>::new_zeroed())).cast::<T>();
        self.0.lock().unwrap().push(storage.as_ptr().expose_provenance());
        storage
    }
}

/// The heap that a kind makes its cells in.
pub fn heap_of<'a>(loader: &Loader<'a>) -> &'a TestHeap {
    // SAFETY: load() gives the loader this heap.
    unsafe { &*loader.vm.cast() }
}

/// What every cell of the heap starts with.
#[repr(C)]
pub struct Header(pub Rule);

pub trait TestCell {
    const KIND: &'static Kind;
}

/// A reference to a cell of the heap.
pub struct To<T>(pub NonNull<T>);

impl<T> Clone for To<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for To<T> {}

impl<T> Deref for To<T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: The cells stay forever.
        unsafe { self.0.as_ref() }
    }
}

impl<T: TestCell> To<T> {
    pub fn new(make: impl FnOnce(Header) -> T) -> Self {
        Self::with_rule(Rule::Written(T::KIND), make)
    }

    pub fn with_rule(rule: Rule, make: impl FnOnce(Header) -> T) -> Self {
        let storage = HEAP.allocate::<T>();
        // SAFETY: The storage is new.
        unsafe { storage.write(make(Header(rule))) };
        Self(storage)
    }

    pub fn write(self, writer: &mut Writer<'_>) {
        // SAFETY: The cells stay forever, and each has its header.
        unsafe { writer.write_reference(self.0.cast()) };
    }

    pub fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let (cell, kind) = loader.read_reference()?;
        match kind == T::KIND {
            true => Ok(Self(cell.cast())),
            false => Err(Refusal::damaged(&format!(
                "a {} in place of a {}",
                kind.name,
                T::KIND.name
            ))),
        }
    }
}

impl<T: TestCell> SnapshotField for To<T> {
    fn wire() -> Wire {
        Wire::Reference
    }

    fn write(&self, writer: &mut Writer<'_>) {
        To::write(*self, writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        To::read(loader)
    }
}

struct TestCells;

// SAFETY: Each cell has its own kind in its header.
unsafe impl Cells for TestCells {
    unsafe fn rule_of(&self, cell: AnyCell) -> Rule {
        // SAFETY: The caller passes a cell of the heap, and each starts with its header.
        unsafe { cell.cast::<Header>().as_ref() }.0
    }
}

pub fn save<T>(root: To<T>) -> Result<Vec<u8>, Vec<Refusal>> {
    let file = save_unchecked(root)?;
    assert_eq!(check_descriptions(&file), Ok(()));
    Ok(file)
}

pub fn save_unchecked<T>(root: To<T>) -> Result<Vec<u8>, Vec<Refusal>> {
    // SAFETY: The root is a cell of the heap.
    unsafe { Writer::new(&HEAP, (&raw const HEAP).cast(), &TestCells).write(&[root.0.cast()]) }
}

pub fn load<T: TestCell>(file: &[u8], kinds: &[&'static Kind]) -> Result<To<T>, Refusal> {
    let find_kind = |name: &str| kinds.iter().copied().find(|kind| kind.name == name);
    let loader = Loader::new(&HEAP, (&raw const HEAP).cast(), file, &find_kind)?;
    // SAFETY: The kinds take the VM for this heap, and nothing looks at its cells if this fails.
    match unsafe { loader.load() }?[..] {
        [(cell, kind)] if kind == T::KIND => Ok(To(cell.cast())),
        _ => Err(Refusal::damaged("its root is another one")),
    }
}

pub fn words(refusals: &[Refusal]) -> Vec<String> {
    refusals.iter().map(Refusal::to_string).collect()
}
