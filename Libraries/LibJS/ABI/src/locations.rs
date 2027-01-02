/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The memory nodes read and write, as sets of abstract locations.
//!
//! Every op declares the locations it may read and write beyond its inputs
//! and outputs (see `NodeProperties`). Passes ask one question of them: may
//! a node's writes change what another node read (`Locations::intersects`)?
//! Locations are coarse kinds of memory, so subdividing one (named slots by
//! offset, say) would not change that question.

/// A set of abstract locations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Locations(u16);

impl Locations {
    pub const NONE: Self = Self(0);
    /// Interpreter frame slots and the fields of execution contexts.
    pub const FRAME: Self = Self(1 << 0);
    /// The values of named properties of objects.
    pub const NAMED_SLOTS: Self = Self(1 << 1);
    /// The shapes of objects, and with them their prototypes and which named
    /// properties they have.
    pub const SHAPES: Self = Self(1 << 2);
    /// The values of indexed elements of objects, but not those of typed
    /// arrays, which are `BUFFER_BYTES`.
    pub const ELEMENTS: Self = Self(1 << 3);
    /// How objects store their elements: the kind of storage, how many
    /// elements there are and how many there is room for.
    pub const ELEMENT_COUNTS: Self = Self(1 << 4);
    /// The bindings of global declarative environments.
    pub const GLOBAL_BINDINGS: Self = Self(1 << 5);
    /// The bindings of declarative environments at static coordinates. The
    /// nodes that access them also count as accessing `GLOBAL_BINDINGS`,
    /// since a coordinate may lead to the global declarative environment.
    pub const BINDINGS: Self = Self(1 << 6);
    /// The internal state of iterators.
    pub const ITERATORS: Self = Self(1 << 7);
    /// The entries of keyed collections (Map, Set, WeakMap and WeakSet
    /// objects).
    pub const COLLECTIONS: Self = Self(1 << 8);
    /// Whether another thread interrupted the VM. Nothing reads it but
    /// `Op::CheckInterrupt`, which counts as writing it: a check has to stay
    /// in its loop, and no other node gets in its way.
    pub const INTERRUPT: Self = Self(1 << 9);
    /// The state of the generator of `Math.random`. No node names it but
    /// `Float64Function::Random`, which reads and writes it: every draw
    /// gives its own number where the code has it. Like `INTERRUPT`, it is
    /// part of `ALL`.
    pub const RANDOM_GENERATOR: Self = Self(1 << 10);
    /// The length and cached storage offset of typed arrays, and the
    /// lengths and offsets of views and buffers that their getters read.
    /// Detaching or resizing a buffer can change these. Growing ordinary
    /// arrays cannot.
    pub const TYPED_ARRAY_STORAGE: Self = Self(1 << 11);
    /// Fields that only code outside the JIT can change. These include the
    /// target and handler of a proxy and the fields and cached wrappers of
    /// host objects.
    pub const RUNTIME_FIELDS: Self = Self(1 << 12);
    /// The system clock of the host, which changes without the code. No node
    /// names it but `Float64Function::DateNow`, which reads and writes it:
    /// every call reads the time when it runs, and stays in its loop. Like
    /// `RANDOM_GENERATOR`, it is part of `ALL`.
    pub const HOST_TIME: Self = Self(1 << 13);
    /// The time values of Date objects, and the system time zone their local
    /// fields depend on. Only native functions change them, which compiled
    /// code calls like any native function, and the helper of
    /// `Date.prototype.setTime`, which writes this location. Another thread
    /// may change the time zone at any time, but without an order to the
    /// steps of the script: only native functions (`Atomics`, the event
    /// loop) and the inline atomic accesses that write this location (see
    /// `SYNCHRONIZED`) make the script synchronize with other threads. So
    /// code that does neither may read the time zone once for all of it, as
    /// if the change came after it.
    pub const DATES: Self = Self(1 << 14);
    /// The bytes of ArrayBuffers and SharedArrayBuffers, which typed arrays
    /// and DataViews of a buffer share. No object stores its elements there.
    pub const BUFFER_BYTES: Self = Self(1 << 15);
    /// Every location.
    pub const ALL: Self = Self(u16::MAX);

    /// Named properties: their values and which objects have them.
    pub const NAMED: Self = Self::NAMED_SLOTS.union(Self::SHAPES);
    /// Indexed elements: their values and how they are stored.
    pub const ELEMENTS_AND_COUNTS: Self = Self::ELEMENTS.union(Self::ELEMENT_COUNTS);
    /// What an atomic access of compiled code writes (see `Op::AtomicsAccess`):
    /// it synchronizes the script with other threads, so it writes every
    /// location that another thread may change. Those are the bytes of shared
    /// buffers, and the time zone in `DATES`. The other locations are
    /// not: frames, objects, bindings, iterators, collections and the state of
    /// `Math.random` belong to this thread. The lengths in
    /// `TYPED_ARRAY_STORAGE` that another thread may change are those of
    /// growable SharedArrayBuffers, whose views compiled code never caches. Runtime
    /// fields change only outside compiled code. `HOST_TIME` and `INTERRUPT`
    /// are read only by the nodes that also write them.
    pub const SYNCHRONIZED: Self = Self::BUFFER_BYTES.union(Self::DATES);

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl core::ops::BitOr for Locations {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        self.union(other)
    }
}

impl core::ops::BitOrAssign for Locations {
    fn bitor_assign(&mut self, other: Self) {
        *self = self.union(other);
    }
}

#[cfg(test)]
mod tests {
    use super::Locations;

    #[test]
    fn sets_of_locations() {
        assert!(Locations::NAMED.intersects(Locations::SHAPES));
        assert!(!Locations::NAMED.intersects(Locations::ELEMENTS_AND_COUNTS));
        assert!(!Locations::ELEMENTS.intersects(Locations::ELEMENT_COUNTS));
        assert!(!Locations::ELEMENTS_AND_COUNTS.intersects(Locations::BUFFER_BYTES));
        assert!(Locations::ALL.intersects(Locations::GLOBAL_BINDINGS));
        assert!(Locations::NONE.is_empty() && !Locations::NONE.intersects(Locations::ALL));
        let mut locations = Locations::FRAME;
        locations |= Locations::ELEMENTS;
        assert_eq!(locations, Locations::FRAME | Locations::ELEMENTS);
    }
}
