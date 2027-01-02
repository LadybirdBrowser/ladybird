/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Wrapper worlds, see Documentation/WrapperArchitecture.md.

use core::cell::{Cell, OnceCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicU64, Ordering};

use ak::Utf16String;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcWeak, Trace, Vm};
use liburl_rust::FfiOrigin;
use liburl_rust::origin::Origin;

use crate::bindings::lent_string::LentUtf16String;
use crate::bindings::wrapper::WorldWrappers;
use crate::html::environments::agent_data;

#[derive(Clone, Copy, PartialEq, Eq)]
enum WrapperWorldType {
    Main,
    Extension,
    PageSnapshot,
}

#[derive(Trace)]
pub(crate) struct WrapperWorldData {
    #[gc(untraced)]
    r#type: WrapperWorldType,

    /// The isolation group of the realms of the world in LibJS, which is 0 for a main world.
    #[gc(untraced)]
    isolation_group: u64,

    /// The wrappers that a world other than the main one remembers and preserves, whichever realm of the world they are
    /// in. Those of the main world are in a slot of each wrappable.
    wrappers: WorldWrappers,

    /// An origin of the world's own, other than that of its window, which the requests of its script to URLs of that
    /// origin have. Its owner decides it once.
    #[gc(untraced)]
    origin: OnceCell<Option<Origin>>,

    /// Whether script of the world may compile strings, and WebAssembly bytes, unless it is the main world.
    #[gc(untraced)]
    allows_eval: Cell<bool>,
    #[gc(untraced)]
    allows_wasm: Cell<bool>,
}

static WRAPPER_WORLD_CLASS: EmbedderClass<WrapperWorldData> = EmbedderClass::new("WrapperWorld");

impl EmbedderValue for WrapperWorldData {
    const CLASS: &'static EmbedderClass<Self> = &WRAPPER_WORLD_CLASS;
}

/// The identity of one observable world of wrappers. Each Window has one realm per world: its principal realm in the
/// main world, and in a world other than the main one a realm that is created the first time script of that world needs
/// it, see crate::bindings::world_realms. An object has one wrapper per world, in the realm that its relevant global
/// object has in the world.
#[derive(Clone, Copy, PartialEq, Eq, Trace)]
pub(crate) struct WrapperWorld(Gc<EmbedderCell<WrapperWorldData>>);

impl WrapperWorld {
    fn create(vm: &Vm, r#type: WrapperWorldType) -> Self {
        static NEXT_ISOLATION_GROUP: AtomicU64 = AtomicU64::new(1);
        let isolation_group = match r#type {
            WrapperWorldType::Main => 0,
            WrapperWorldType::Extension | WrapperWorldType::PageSnapshot => {
                NEXT_ISOLATION_GROUP.fetch_add(1, Ordering::Relaxed)
            }
        };
        Self(WRAPPER_WORLD_CLASS.allocate(vm, |_| WrapperWorldData {
            r#type,
            isolation_group,
            wrappers: WorldWrappers::default(),
            origin: OnceCell::new(),
            allows_eval: Cell::new(true),
            allows_wasm: Cell::new(true),
        }))
    }

    /// # Safety
    ///
    /// `cell` must be a live cell from cell().
    pub(crate) unsafe fn from_cell(cell: NonNull<c_void>) -> Self {
        // SAFETY: Guaranteed by the caller.
        Self(unsafe { Gc::from_non_null(cell.cast()) })
    }

    /// The cell of the world, as C++ keeps it.
    pub(crate) fn cell(self) -> NonNull<c_void> {
        self.0.as_non_null().cast()
    }

    pub(crate) fn is_main_world(self) -> bool {
        self.0.r#type == WrapperWorldType::Main
    }

    /// Whether the windows of the world have what those of the main world have from the start, for who compares the two.
    pub(crate) fn has_what_the_main_world_starts_with(self) -> bool {
        matches!(self.0.r#type, WrapperWorldType::Main | WrapperWorldType::PageSnapshot)
    }

    pub(crate) fn isolation_group(self) -> u64 {
        self.0.isolation_group
    }

    pub(crate) fn wrappers(&self) -> &WorldWrappers {
        assert!(
            !self.is_main_world(),
            "the wrappers of the main world are in their wrappables"
        );
        &self.0.wrappers
    }

    pub(crate) fn origin(&self) -> Option<&Origin> {
        self.0.origin.get()?.as_ref()
    }

    pub(crate) fn allows_compilation(self, wasm: bool) -> bool {
        if wasm {
            self.0.allows_wasm.get()
        } else {
            self.0.allows_eval.get()
        }
    }
}

/// A weak reference to a wrapper world.
#[derive(Trace)]
pub(crate) struct WeakWrapperWorld(GcWeak<EmbedderCell<WrapperWorldData>>);

impl WeakWrapperWorld {
    pub(crate) fn new(vm: &Vm, world: WrapperWorld) -> Self {
        Self(GcWeak::new(vm.heap(), world.0))
    }

    pub(crate) fn get(&self) -> Option<WrapperWorld> {
        self.0.get().map(WrapperWorld)
    }
}

/// The main world of the surrounding agent, which the first call creates.
pub(crate) fn main_world(vm: &Vm) -> WrapperWorld {
    let agent_data = agent_data(vm);
    agent_data.main_world.get().unwrap_or_else(|| {
        let world = WrapperWorld::create(vm, WrapperWorldType::Main);
        agent_data.main_world.set(Some(world));
        world
    })
}

/// A new world whose realms show what scripts have changed in those of the main world. The agent does not keep it.
pub(crate) fn world_to_compare_with_main_world(vm: &Vm) -> WrapperWorld {
    WrapperWorld::create(vm, WrapperWorldType::PageSnapshot)
}

/// The world other than the main one of the name, as that of a browser extension, of the surrounding agent. The first
/// call for a name creates the world, which the agent keeps from then on.
pub(crate) fn extension_world(vm: &Vm, name: &Utf16String) -> WrapperWorld {
    let agent_data = agent_data(vm);
    if let Some(world) = agent_data.extension_worlds.borrow().get(name) {
        return *world;
    }
    let world = WrapperWorld::create(vm, WrapperWorldType::Extension);
    agent_data.extension_worlds.borrow_mut(vm).insert(name.clone(), world);
    world
}

/// extension_world(), for C++.
#[unsafe(no_mangle)]
pub extern "C" fn web_bindings_extension_world(name: LentUtf16String<'_>) -> NonNull<c_void> {
    extension_world(Vm::of_this_thread(), &name.to_utf16_string()).cell()
}

/// # Safety
///
/// `world` must be the live cell of a wrapper world.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_wrapper_world_origin_is_decided(world: NonNull<c_void>) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { WrapperWorld::from_cell(world) }.0.origin.get().is_some()
}

/// Decides the origin of the wrapper world, which is null if it has none of its own.
///
/// # Safety
///
/// `world` must be the live cell of a wrapper world whose origin is not decided, and `origin` valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_decide_wrapper_world_origin(world: NonNull<c_void>, origin: Option<&FfiOrigin>) {
    // SAFETY: Guaranteed by the caller.
    let (world, origin) = unsafe { (WrapperWorld::from_cell(world), origin.map(|origin| origin.to_origin())) };
    world
        .0
        .origin
        .set(origin)
        .expect("the origin of a wrapper world is decided once");
}

/// # Safety
///
/// `world` must be the live cell of a wrapper world.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_restrict_compilation_in_wrapper_world(
    world: NonNull<c_void>,
    allows_eval: bool,
    allows_wasm: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let world = unsafe { WrapperWorld::from_cell(world) };
    world.0.allows_eval.set(allows_eval);
    world.0.allows_wasm.set(allows_wasm);
}
