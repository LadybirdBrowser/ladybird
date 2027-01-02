/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Writes the state of a realm: the global object and the global environment, what scripts changed about built-in objects,
//! and all that these lead to. An embedder adds what else it keeps alive.

use core::cell::{Cell, RefCell};
use core::hash::Hash;
use std::collections::HashMap;

use ak::Utf16FlyString;
use foldhash::fast::RandomState;
use libsnapshot_rust::stream::ByteWriter;
use libsnapshot_rust::{AnyCell, Cells, Refusal, Rule, Writer};

use super::builtin_changes::BUILTIN;
use super::builtins::Builtins;
use super::code::CodeToWrite;
use super::embedder::EmbedderWithPage;
use super::frames::empty_registers_that_paused_functions_never_read_again;
use super::kinds::{header, is_class_of_embedder, kinds_with_heads, place_among_heads, rule_of_cell};
use super::paused_code::PausePoints;
use crate::gc::class::class_of;
use crate::gc::class_id::ClassId;
use crate::gc::defer_gc::{DeferGc, Deferred};
use crate::interpreter::vm::Vm;
use crate::jit::tier_up::wait_for_compile_jobs;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::object::Object;
use crate::layout::realm::Realm;
use crate::utf16::Utf16View;

/// Things that the file has once each, and refers to by number.
pub struct Numbered<K, T> {
    numbers: HashMap<K, u32, RandomState>,
    pub entries: Vec<T>,
}

impl<K, T> Default for Numbered<K, T> {
    fn default() -> Self {
        Self {
            numbers: HashMap::default(),
            entries: Vec::new(),
        }
    }
}

impl<K: Eq + Hash, T> Numbered<K, T> {
    pub fn number_of(&mut self, key: K, entry: impl FnOnce() -> T) -> u32 {
        let next = self.entries.len() as u32;
        *self.numbers.entry(key).or_insert_with(|| {
            self.entries.push(entry());
            next
        })
    }
}

/// What the kinds of this library need besides the writer of LibSnapshot.
pub struct RealmWriter<'a> {
    pub vm: &'a Vm,
    pub defer_gc: &'a DeferGc<'a>,
    pub realm: Gc<Realm>,
    pub embedder: Option<EmbedderWithPage>,
    pub builtins: RefCell<Builtins<'a>>,
    names: RefCell<Numbered<Utf16FlyString, Utf16FlyString>>,
    pub size_of_strings: Cell<usize>,
    pub code: RefCell<CodeToWrite>,
    pub pause_points: PausePoints<'a>,
    /// The cells of each kind with a head, in the order of their numbers.
    cells_with_heads: Vec<RefCell<Deferred<'a, Vec<Gc<CellHeader>>>>>,
}

impl<'a> RealmWriter<'a> {
    pub fn of(writer: &Writer<'a>) -> &'a Self {
        // SAFETY: write_realm() gives one to the writer, which outlives it.
        unsafe { &*writer.vm.cast() }
    }

    /// The number of a string that names something. The file has each of them once.
    pub fn number_of_name(&self, name: &Utf16FlyString) -> u32 {
        self.names.borrow_mut().number_of(name.clone(), || name.clone())
    }

    /// Whether the cell is an EmbedderCell, which is no object. The host objects of an embedder are objects.
    pub fn is_embedder_cell(cell: Gc<CellHeader>) -> bool {
        class_of(cell).id == ClassId::EmbedderCell
    }

    /// Whether the cell is an object that the realm did not have from the start. Native functions that nobody has changed
    /// and that capture nothing don't count, as they can be made again at any time.
    pub fn is_object_of_script(&self, cell: Gc<CellHeader>) -> bool {
        let Some(object) = cell.downcast::<Object>() else {
            return false;
        };
        let captures_nothing = matches!(
            class_of(cell).id,
            ClassId::RawNativeFunction | ClassId::DirectGetterFunction | ClassId::NativeJavaScriptBackedFunction
        );
        let is_native_function_as_made = captures_nothing && object.shape() == self.realm.native_function_shape();
        object.shape().realm() == self.realm && !is_native_function_as_made && !self.is_builtin(cell)
    }

    /// Whether the realm has the cell from the start, also if a script took it away from its place.
    pub fn is_builtin(&self, cell: Gc<CellHeader>) -> bool {
        self.builtins.borrow_mut().find(cell).is_some()
    }

    fn write_names(&self, file: &mut ByteWriter) {
        let names = &self.names.borrow().entries;
        file.unsigned(names.len() as u64);
        for name in names {
            file.text(Utf16View::of_fly_string(name).as_units());
        }
    }

    fn write_heads(&self, file: &mut ByteWriter) {
        for (kind, cells) in kinds_with_heads(self.embedder).zip(&self.cells_with_heads) {
            let cells = cells.borrow();
            file.unsigned(cells.len() as u64);
            for &cell in cells.iter() {
                (kind.write_head)(cell, self, file);
            }
        }
    }

    fn rule_of(&self, cell: Gc<CellHeader>) -> Rule {
        let embedder = self.embedder.map(|embedder| embedder.embedder);
        if let Some(embedder) = embedder.filter(|embedder| (embedder.has_no_class)(cell)) {
            return (embedder.rule_of)(self, cell);
        }
        if self.is_builtin(cell) {
            return Rule::Written(&BUILTIN);
        }
        match embedder.filter(|_| is_class_of_embedder(class_of(cell).id)) {
            Some(embedder) => (embedder.rule_of)(self, cell),
            None => rule_of_cell(cell),
        }
    }
}

// SAFETY: Each class has the kind that is made for its type.
unsafe impl Cells for RealmWriter<'_> {
    unsafe fn rule_of(&self, cell: AnyCell) -> Rule {
        let cell = header(cell);
        let rule = Self::rule_of(self, cell);
        // NB: The writer asks once for each cell, and numbers the cells of a kind in this order.
        if let Rule::Written(kind) = rule
            && let Some(place) = place_among_heads(kind, self.embedder)
        {
            self.cells_with_heads[place].borrow_mut().push(cell);
        }
        rule
    }

    fn refuse_what_was_not_met(&self, writer: &mut Writer<'_>) {
        if let Some(embedder) = self.embedder {
            (embedder.embedder.refuse_what_was_not_met)(self, writer);
        }
    }
}

/// Frees what no script can reach, also if a paused function that never reads it again or the compiler holds it.
/// `cells` are those of the heap, without the ones that have no class.
///
/// # Safety
///
/// As for Heap::collect_garbage_without_scanning_the_stack().
pub unsafe fn collect_garbage_before_writing(vm: &Vm, cells: impl Iterator<Item = Gc<CellHeader>>) {
    DeferGc::scope(vm, |defer_gc| {
        empty_registers_that_paused_functions_never_read_again(defer_gc, cells);
    });
    // NB: The job of a function that ran often holds all that its code refers to, also once its page is gone.
    wait_for_compile_jobs(vm);
    // SAFETY: Guaranteed by the caller.
    unsafe { vm.heap().collect_garbage_without_scanning_the_stack() };
}

/// Writes the state of `realm`. `make_realm` makes another one in the same way as the loading process will: what differs
/// between the two is what scripts did. Returns everything that the file can't have if there is anything of that sort.
pub fn write_realm(vm: &Vm, realm: Gc<Realm>, make_realm: &dyn Fn(&Vm) -> Gc<Realm>) -> Result<Vec<u8>, Vec<Refusal>> {
    // SAFETY: There is no embedder that has to know a page.
    unsafe { write_realm_with(vm, realm, make_realm, None, &[]) }
}

/// write_realm() for a page with more in it than what the language knows of, which `roots_of_embedder` lead to.
///
/// # Safety
///
/// What the embedder has for the page has to be what its kinds take it for.
pub unsafe fn write_realm_with(
    vm: &Vm,
    realm: Gc<Realm>,
    make_realm: &dyn Fn(&Vm) -> Gc<Realm>,
    embedder: Option<EmbedderWithPage>,
    roots_of_embedder: &[Gc<CellHeader>],
) -> Result<Vec<u8>, Vec<Refusal>> {
    if let Some(what) = vm.what_is_under_way() {
        return Err(vec![Refusal {
            is_temporary: true,
            ..Refusal::new(what)
        }]);
    }
    DeferGc::scope(vm, |defer_gc| {
        let builtins = Builtins::compare(vm, defer_gc, realm, make_realm(vm), embedder);
        let mut roots = defer_gc.cover(vec![
            realm.global_object().upcast::<CellHeader>(),
            realm.global_environment().upcast(),
        ]);
        roots.extend(builtins.changed_objects().map(Gc::upcast::<CellHeader>));
        vm.for_each_stored_module(|module| roots.push(module.upcast()));
        roots.extend_from_slice(roots_of_embedder);
        let roots: Vec<AnyCell> = roots.iter().map(|root| root.as_non_null().cast()).collect();
        let context = RealmWriter {
            vm,
            defer_gc,
            realm,
            embedder,
            builtins: RefCell::new(builtins),
            names: RefCell::default(),
            size_of_strings: Cell::default(),
            code: RefCell::default(),
            pause_points: PausePoints::new(defer_gc),
            cells_with_heads: kinds_with_heads(embedder)
                .map(|_| RefCell::new(defer_gc.cover(Vec::new())))
                .collect(),
        };
        let writer = Writer::new(defer_gc, core::ptr::from_ref(&context).cast(), &context);
        // SAFETY: The roots are live cells, and no script runs meanwhile.
        let records = unsafe { writer.write(&roots) }?;

        // NB: Each has things that are among the next ones.
        let [mut heads, mut code, mut file] = core::array::from_fn(|_| ByteWriter::default());
        context.write_heads(&mut heads);
        context
            .code
            .borrow()
            .write(&mut code, |name| context.number_of_name(name));
        context.write_names(&mut file);
        file.length_and_bytes(&code.bytes);
        file.length_and_bytes(&heads.bytes);
        file.length_and_bytes(&records);
        Ok(file.bytes)
    })
}
