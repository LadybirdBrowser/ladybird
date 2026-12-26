/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use super::cell::{CellHeader, Gc};
use super::environment::{DeclarativeEnvironment, GlobalEnvironment};
use super::member::RecordedCell;
use super::object::Object;
use super::shape::WatchpointSet;
use crate::layout_forward::{ForeignCellSlot, Intrinsics, RealmStorage};

#[repr(C)]
pub struct Realm {
    pub header: CellHeader,
    pub global_object: RecordedCell<Option<Gc<Object>>>,
    /// Cached from the global environment.
    pub global_declarative_environment: RecordedCell<Option<Gc<DeclarativeEnvironment>>>,
    pub global_environment: RecordedCell<Option<Gc<GlobalEnvironment>>>,
    pub intrinsics: RecordedCell<Option<Gc<Intrinsics>>>,
    /// Cached from the intrinsics once something asks the realm for it.
    pub string_prototype: RecordedCell<Option<Gc<Object>>>,
    /// [[HostDefined]]: a cell of the embedder, such as the settings object of a web realm.
    pub host_defined: ForeignCellSlot,
    /// Valid while %ArrayIteratorPrototype% has its original `next` (see `runtime::realm_watchpoints`).
    pub array_iterator_next_watchpoint_set: RecordedCell<Option<Gc<WatchpointSet>>>,
    /// Valid while array iterators of the realm have no `return` method (see `runtime::realm_watchpoints`).
    pub array_iterator_return_watchpoint_set: RecordedCell<Option<Gc<WatchpointSet>>>,
    /// The state of the generator of Math.random, which is all zeros until the realm draws its first number (see
    /// `Realm::random_number()`).
    pub random_number_generator_state: Cell<[u64; 2]>,
    pub storage: RealmStorage,
}
