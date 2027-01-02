/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Loads the state of a realm that `writer` wrote into a new realm.
//!
//! First every cell of the file is made, so that there is something to refer to, and then each gets its state. No script
//! runs and nothing is collected until all of it is done.

use core::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::vec::IntoIter;

use ak::Utf16FlyString;
use foldhash::fast::RandomState;
use libsnapshot_rust::stream::ByteReader;
use libsnapshot_rust::{AnyCell, Kind, Loader, Refusal};

use super::code::LoadedCode;
use super::embedder::EmbedderWithPage;
use super::expect;
use super::kinds::{find_kind, kinds_with_heads, place_among_heads};
use super::paused_code::PausePoints;
use crate::gc::class::{Class, GcCell, class_of};
use crate::gc::defer_gc::{DeferGc, Deferred};
use crate::gc::embedder_cell::{EmbedderCell, EmbedderValue};
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::environment::{Environment, PrivateEnvironment};
use crate::layout::object::Object;
use crate::layout::realm::Realm;
use crate::layout::shape::Shape;
use crate::runtime::bound_function::BoundFunction;
use crate::runtime::finalization_registry::FinalizationRegistry;
use crate::runtime::proxy_object::ProxyObject;
use crate::runtime::source_text_module::SourceTextModule;

type CellsToHandOut<'a> = Deferred<'a, IntoIter<Gc<CellHeader>>>;
type ObjectsOfObjects<'a> = Deferred<'a, HashMap<Gc<Object>, Option<Gc<Object>>, RandomState>>;
/// By the class, and whether the objects have a [[ParameterMap]].
type RootShapes<'a> = Deferred<'a, HashMap<(*const Class, bool), Gc<Shape>, RandomState>>;

/// What the kinds of this library need besides the loader of LibSnapshot.
pub struct RealmLoader<'a> {
    pub vm: &'a Vm,
    pub defer_gc: &'a DeferGc<'a>,
    pub realm: Gc<Realm>,
    pub embedder: Option<EmbedderWithPage>,
    names: Vec<Utf16FlyString>,
    pub code: LoadedCode<'a>,
    /// The cells of each kind with a head, which Kind::make() hands out one after the other.
    cells_with_heads: Vec<RefCell<CellsToHandOut<'a>>>,
    /// The prototypes of the objects that start out with another one.
    prototypes: RefCell<ObjectsOfObjects<'a>>,
    objects_with_dictionaries: RefCell<Deferred<'a, HashSet<Gc<Object>, RandomState>>>,
    /// The environments that others are in.
    pub outer_environments: RefCell<Deferred<'a, HashSet<Gc<Environment>, RandomState>>>,
    pub outer_private_environments: RefCell<Deferred<'a, HashSet<Gc<PrivateEnvironment>, RandomState>>>,
    /// What is inside of each proxy and bound function, or nothing while that is being looked for.
    innermost_objects: RefCell<ObjectsOfObjects<'a>>,
    root_shapes: RefCell<RootShapes<'a>>,
    cells_with_external_memory: RefCell<Deferred<'a, Vec<Gc<CellHeader>>>>,
    /// The registries with targets that are gone. The host hears of them once nothing can refuse the file anymore.
    pub registries_to_clean_up: RefCell<Deferred<'a, Vec<Gc<FinalizationRegistry>>>>,
    pub pause_points: PausePoints<'a>,
}

impl<'a> RealmLoader<'a> {
    pub fn of(loader: &Loader<'a>) -> &'a Self {
        // SAFETY: load_realm() gives one to the loader, which outlives it.
        unsafe { &*loader.vm.cast() }
    }

    pub fn name(&self, number: u32) -> Result<Utf16FlyString, Refusal> {
        let name = self.names.get(number as usize).cloned();
        name.ok_or_else(|| Refusal::damaged("a name is out of bounds"))
    }

    fn new(
        vm: &'a Vm,
        defer_gc: &'a DeferGc<'a>,
        realm: Gc<Realm>,
        embedder: Option<EmbedderWithPage>,
        file: &mut ByteReader<'a>,
    ) -> Result<Self, Refusal> {
        let names = (0..file.count()?).map(|_| Ok(Utf16FlyString::from_utf16_string(&file.text()?)));
        let names = names.collect::<Result<Vec<_>, Refusal>>()?;
        let mut code = ByteReader::new(file.length_and_bytes()?);
        let code = LoadedCode::read(vm, defer_gc, realm, &mut code, &names)?;
        let mut context = Self {
            vm,
            defer_gc,
            realm,
            embedder,
            names,
            code,
            cells_with_heads: Vec::new(),
            prototypes: RefCell::new(defer_gc.cover(HashMap::default())),
            objects_with_dictionaries: RefCell::new(defer_gc.cover(HashSet::default())),
            outer_environments: RefCell::new(defer_gc.cover(HashSet::default())),
            outer_private_environments: RefCell::new(defer_gc.cover(HashSet::default())),
            innermost_objects: RefCell::new(defer_gc.cover(HashMap::default())),
            root_shapes: RefCell::new(defer_gc.cover(HashMap::default())),
            cells_with_external_memory: RefCell::new(defer_gc.cover(Vec::new())),
            registries_to_clean_up: RefCell::new(defer_gc.cover(Vec::new())),
            pause_points: PausePoints::new(defer_gc),
        };
        let mut heads = ByteReader::new(file.length_and_bytes()?);
        for kind in kinds_with_heads(embedder) {
            let count = heads.unsigned()?;
            let mut cells = defer_gc.cover(Vec::new());
            for _ in 0..count {
                // NB: Each head has at least a byte, so this ends with the file.
                cells.push((kind.make)(&context, &mut heads)?);
            }
            let cells = RefCell::new(defer_gc.cover(cells.into_inner().into_iter()));
            context.cells_with_heads.push(cells);
        }
        expect(heads.is_at_end(), "more bytes follow the heads")?;
        Ok(context)
    }

    /// Heap::allocate_zeroed() for every cell that gets its state from the file instead of from a constructor.
    ///
    /// # Safety
    ///
    /// `initialize` has to write a header for the class of T.
    pub unsafe fn allocate_cell<T: GcCell>(&self, initialize: impl FnOnce(*mut T)) -> Gc<T> {
        // SAFETY: The caller promises the same.
        let cell = unsafe { self.vm.heap().allocate_zeroed::<T>(self.defer_gc, initialize) };
        if T::CLASS.type_info.external_memory_size.is_some() {
            self.cells_with_external_memory.borrow_mut().push(cell.upcast());
        }
        cell
    }

    /// A cell for a value of the embedder, which others can refer to until EmbedderCell::fill() gives it the value.
    /// Everything in it is zero so far.
    pub fn allocate_embedder_cell<T: EmbedderValue>(&self) -> Gc<EmbedderCell<T>> {
        let class = EmbedderCell::<T>::CLASS;
        // SAFETY: A cell starts with its header.
        unsafe {
            self.allocate_cell(|cell: *mut EmbedderCell<T>| {
                cell.cast::<CellHeader>().write(CellHeader::for_class(class));
            })
        }
    }

    /// Tells the heap how much external memory the cells have now, as constructors and setters do for other cells.
    fn report_external_memory(&self) {
        let cells = self.cells_with_external_memory.borrow();
        let sizes = cells.iter().filter_map(|&cell| {
            let external_memory_size = class_of(cell).type_info.external_memory_size?;
            // SAFETY: The cell is one of the class, and has its state.
            Some(unsafe { external_memory_size(cell.as_ptr().cast()) })
        });
        self.vm.heap().did_allocate_external_memory(sizes.sum());
    }

    /// The shape that the objects of a class start with. Caches and compiled code go by the shape alone, so objects that
    /// don't look up properties like ordinary ones get shapes that no other class has (see the root shapes in Intrinsics).
    pub fn root_shape(&self, class: &'static Class, has_parameter_map: bool) -> Gc<Shape> {
        let methods = class.object_methods.expect("an object class has internal methods");
        if !has_parameter_map && !methods.have_exotic_property_access() {
            return self.realm.empty_object_shape();
        }
        let mut root_shapes = self.root_shapes.borrow_mut();
        *root_shapes.entry((class, has_parameter_map)).or_insert_with(|| {
            let shape = Shape::create(self.vm, self.realm);
            if has_parameter_map {
                shape.set_has_parameter_map();
            }
            shape
        })
    }

    /// Makes the shape of an object without properties a dictionary, and sees to it that it is one in the end.
    pub fn give_dictionary(&self, object: Gc<Object>) {
        self.objects_with_dictionaries.borrow_mut().insert(object);
        self.restore_dictionary(object);
    }

    /// Getting a prototype or becoming one leaves an object whose dictionary is small with an ordinary shape.
    fn restore_dictionary(&self, object: Gc<Object>) {
        let shape = object.shape();
        if !shape.is_dictionary() && self.objects_with_dictionaries.borrow().contains(&object) {
            object.unsafe_set_shape(shape.create_dictionary_transition(self.vm));
        }
    }

    /// Gives the object its prototype when every object has its properties.
    pub fn set_prototype_in_the_end(&self, object: Gc<Object>, prototype: Option<Gc<Object>>) {
        if object.prototype() != prototype {
            self.prototypes.borrow_mut().insert(object, prototype);
        }
    }

    /// Changing an object takes time for everything that inherits from it. So each object gets its prototype before it
    /// becomes the prototype of others.
    fn set_prototypes(&self) -> Result<(), Refusal> {
        let prototypes = self.prototypes.borrow();
        let prototype_of = |object| prototypes.get(&object).copied().unwrap_or_else(|| object.prototype());
        let mut has_prototype = self.defer_gc.cover(HashMap::<Gc<Object>, bool, RandomState>::default());
        let mut chain = self.defer_gc.cover(Vec::new());
        for &object in prototypes.keys() {
            let mut next = Some(object);
            while let Some(object) = next {
                match has_prototype.get(&object).copied() {
                    Some(true) => break,
                    Some(false) => return Err(Refusal::damaged("an object inherits from itself")),
                    None => has_prototype.insert(object, false),
                };
                chain.push(object);
                next = prototype_of(object);
            }
            while let Some(object) = chain.pop() {
                let prototype = prototype_of(object);
                if let Some(prototype) = prototype {
                    prototype.convert_to_prototype_if_needed(self.vm);
                    self.restore_dictionary(prototype);
                }
                object.set_prototype(self.vm, prototype);
                self.restore_dictionary(object);
                has_prototype.insert(object, true);
            }
        }
        Ok(())
    }

    /// What is inside of all the proxies and bound functions around it. No script can make two that are in each other.
    pub fn innermost_object(&self, object: Gc<Object>) -> Result<Gc<Object>, Refusal> {
        let mut innermost_objects = self.innermost_objects.borrow_mut();
        let mut wrappers = self.defer_gc.cover(Vec::new());
        let mut current = object;
        let innermost_object = loop {
            match innermost_objects.get(&current) {
                Some(Some(object)) => break *object,
                Some(None) => return Err(Refusal::damaged("objects wrap each other")),
                None => {}
            }
            let target_of_proxy = || current.downcast::<ProxyObject>()?.target();
            let target_of_bound_function =
                || Some(current.downcast::<BoundFunction>()?.bound_target_function().upcast());
            let Some(target) = target_of_proxy().or_else(target_of_bound_function) else {
                break current;
            };
            innermost_objects.insert(current, None);
            wrappers.push(current);
            current = target;
        };
        for &wrapper in wrappers.iter() {
            innermost_objects.insert(wrapper, Some(innermost_object));
        }
        Ok(innermost_object)
    }

    /// Refuses chains that come back to where they were. Looking something up would never end in one, and no script can
    /// make it.
    fn check_chains<T>(
        &self,
        starts: &HashSet<Gc<T>, RandomState>,
        next: impl Fn(Gc<T>) -> Option<Gc<T>>,
        otherwise: &str,
    ) -> Result<(), Refusal> {
        let mut seen_from = self.defer_gc.cover(HashMap::<Gc<T>, usize, RandomState>::default());
        for (start, &first) in starts.iter().enumerate() {
            let mut current = Some(first);
            while let Some(cell) = current {
                match seen_from.insert(cell, start) {
                    Some(earlier_start) if earlier_start == start => return Err(Refusal::damaged(otherwise)),
                    Some(_) => break,
                    None => current = next(cell),
                }
            }
        }
        Ok(())
    }
}

/// Kind::make() for a kind with heads.
pub fn next_cell(loader: &mut Loader<'_>, kind: &'static Kind) -> Result<AnyCell, Refusal> {
    let context = RealmLoader::of(loader);
    let place = place_among_heads(kind, context.embedder).expect("the kind has heads");
    let cell = context.cells_with_heads[place].borrow_mut().next();
    let cell = cell.ok_or_else(|| Refusal::damaged("a cell has no head"))?;
    Ok(cell.as_non_null().cast())
}

/// Loads the state in `file` into `realm`, a new one that no script ran in. The file has to be one that this build wrote.
/// A damaged one is refused, or loads as another state that has no wrong cells in it but can still end the process when
/// a script comes to what is wrong about it.
///
/// `add_module` gets each module that scripts can import once more. The host has to give them the same one then.
///
/// # Safety
///
/// If this refuses, the realm may have part of the state, in cells that are not complete. The process has to end then,
/// without running a script or allocating a cell.
pub unsafe fn load_realm(
    vm: &Vm,
    realm: Gc<Realm>,
    file: &[u8],
    add_module: &dyn Fn(Gc<SourceTextModule>),
) -> Result<(), Refusal> {
    // SAFETY: Guaranteed by the caller, and there is no embedder that has to know a page.
    unsafe { load_realm_with(vm, realm, file, add_module, None) }
}

/// load_realm() for what write_realm_with() wrote.
///
/// # Safety
///
/// As for load_realm(), and what the embedder has for the page has to be what its kinds take it for.
pub unsafe fn load_realm_with(
    vm: &Vm,
    realm: Gc<Realm>,
    file: &[u8],
    add_module: &dyn Fn(Gc<SourceTextModule>),
    embedder: Option<EmbedderWithPage>,
) -> Result<(), Refusal> {
    let defer_gc = DeferGc::new(vm);
    let result = load_file(vm, &defer_gc, realm, file, add_module, embedder);
    if result.is_err() {
        defer_gc.end_without_collecting();
    }
    result
}

fn load_file<'a>(
    vm: &'a Vm,
    defer_gc: &'a DeferGc<'a>,
    realm: Gc<Realm>,
    file: &'a [u8],
    add_module: &dyn Fn(Gc<SourceTextModule>),
    embedder: Option<EmbedderWithPage>,
) -> Result<(), Refusal> {
    let mut file = ByteReader::new(file);
    let context = RealmLoader::new(vm, defer_gc, realm, embedder, &mut file)?;
    let records = file.length_and_bytes()?;
    expect(file.is_at_end(), "more bytes follow the state of the realm")?;
    let find_kind = |name: &str| find_kind(name, embedder);
    let loader = Loader::new(defer_gc, core::ptr::from_ref(&context).cast(), records, &find_kind)?;
    // SAFETY: The context is what the kinds take it for, no script runs, and nothing is collected if this refuses.
    unsafe { loader.load() }?;
    context.set_prototypes()?;
    context.check_chains(
        &context.outer_environments.borrow(),
        |environment| environment.outer.get(),
        "an environment is around itself",
    )?;
    context.check_chains(
        &context.outer_private_environments.borrow(),
        |environment| environment.outer.get(),
        "a class is around itself",
    )?;
    context.code.find_imports_again(&context)?;
    context.code.drop_executables();
    context.code.modules().for_each(add_module);
    if let Some(embedder) = embedder {
        (embedder.embedder.finish_loading)(&context)?;
    }
    context.report_external_memory();
    for &registry in context.registries_to_clean_up.borrow().iter() {
        vm.host_enqueue_finalization_registry_cleanup_job()(vm, registry);
    }
    Ok(())
}
