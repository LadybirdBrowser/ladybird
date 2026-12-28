/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;
use std::collections::HashMap;

use ak::{Utf16FlyString, Utf16String};
use libgc_api::Trace;

use crate::gc::class::{ExternalMemorySize, GcCell, define_cell};
use crate::gc::gc_ref_cell::GcRefCell;
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::utf16::{Utf16View, utf16_string_external_memory_size};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Unique,
    Global,
    Private,
}

#[repr(C)]
#[derive(Trace)]
pub struct Symbol {
    header: CellHeader,
    #[gc(untraced)]
    kind: Kind,
    /// The number of a well-known symbol (see WellKnownSymbol) plus one, or 0 for any other symbol.
    #[gc(untraced)]
    well_known_number: Cell<u8>,
    description: Option<Utf16String>,
}

define_cell!(Symbol, Symbol, external_memory_size: external_memory_size);

// Symbol::external_memory_size(): the storage of the description.
impl ExternalMemorySize for Symbol {
    fn external_memory_size(&self) -> usize {
        self.description.as_ref().map_or(0, utf16_string_external_memory_size)
    }
}

/// Calls `$callback` with the name and the snake_case name of every well-known symbol, like
/// JS_ENUMERATE_WELL_KNOWN_SYMBOLS.
macro_rules! enumerate_well_known_symbols {
    ($callback:ident) => {
        $callback! {
            (asyncDispose, async_dispose),
            (asyncIterator, async_iterator),
            (dispose, dispose),
            (hasInstance, has_instance),
            (isConcatSpreadable, is_concat_spreadable),
            (iterator, iterator),
            (match, match_),
            (matchAll, match_all),
            (replace, replace),
            (replaceAll, replace_all),
            (search, search),
            (species, species),
            (split, split),
            (toPrimitive, to_primitive),
            (toStringTag, to_string_tag),
            (unscopables, unscopables),
        }
    };
}

pub(crate) use enumerate_well_known_symbols;

macro_rules! define_well_known_symbol_numbers {
    ($(($symbol_name:ident, $snake_name:ident),)*) => {
        /// The well-known symbols by name, for constants that name one, as each VM has a cell of its own for it.
        #[allow(non_camel_case_types, reason = "the variants have the names of the fields of WellKnownSymbols")]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(u8)]
        pub enum WellKnownSymbol {
            $($snake_name,)*
        }

        impl WellKnownSymbol {
            pub const ALL: &[Self] = &[$(Self::$snake_name,)*];
            /// The names of the symbols as the specification has them after the "@@", in the same order.
            const NAMES: &[&str] = &[$(stringify!($symbol_name),)*];

            /// The symbol that `name` names after an "@@", like "@@toStringTag".
            pub const fn from_name(name: &str) -> Self {
                let name = name.as_bytes();
                let mut number = 0;
                while number < Self::NAMES.len() {
                    let candidate = Self::NAMES[number].as_bytes();
                    let mut matches = candidate.len() + 2 == name.len();
                    let mut index = 0;
                    while matches && index < candidate.len() {
                        matches = candidate[index] == name[index + 2];
                        index += 1;
                    }
                    if matches {
                        return Self::ALL[number];
                    }
                    number += 1;
                }
                panic!("there is no well-known symbol with this name")
            }
        }
    };
}

enumerate_well_known_symbols!(define_well_known_symbol_numbers);

impl Symbol {
    fn new(description: Option<Utf16String>, kind: Kind) -> Self {
        Self {
            header: CellHeader::for_class(Self::CLASS),
            kind,
            well_known_number: Cell::new(0),
            description,
        }
    }

    pub fn create(vm: &Vm, description: Option<Utf16String>, kind: Kind) -> Gc<Symbol> {
        vm.heap().allocate(|_| Self::new(description, kind))
    }

    pub fn create_private(vm: &Vm) -> Gc<Symbol> {
        Self::create(vm, None, Kind::Private)
    }

    pub fn description(&self) -> Option<&Utf16String> {
        self.description.as_ref()
    }

    /// Which well-known symbol of its VM this is, if it is one.
    #[inline]
    pub fn well_known_symbol(&self) -> Option<WellKnownSymbol> {
        WellKnownSymbol::ALL
            .get(usize::from(self.well_known_number.get()).wrapping_sub(1))
            .copied()
    }

    /// Notes which well-known symbol of its VM this is.
    pub(crate) fn set_well_known_symbol(&self, symbol: WellKnownSymbol) {
        self.well_known_number.set(symbol as u8 + 1);
    }

    pub fn is_global(&self) -> bool {
        self.kind == Kind::Global
    }

    pub fn is_private(&self) -> bool {
        self.kind == Kind::Private
    }

    // 20.4.3.3.1 SymbolDescriptiveString ( sym ), https://tc39.es/ecma262/#sec-symboldescriptivestring
    pub fn descriptive_string(&self) -> Utf16String {
        // 1. Let desc be sym's [[Description]] value.
        // 2. If desc is undefined, set desc to the empty String.
        // 3. Assert: desc is a String.
        let description = self.description.as_ref().map_or(Utf16View::EMPTY, Utf16View::of_string);

        // 4. Return the string-concatenation of "Symbol(", desc, and ")".
        crate::utf16::concatenate(&[Utf16View::Ascii(b"Symbol("), description, Utf16View::Ascii(b")")])
    }

    // 20.4.5.1 KeyForSymbol ( sym ), https://tc39.es/ecma262/#sec-keyforsymbol
    pub fn key(&self) -> Option<Utf16String> {
        // 1. For each element e of the GlobalSymbolRegistry List, do
        //    a. If SameValue(e.[[Symbol]], sym) is true, return e.[[Key]].
        if self.is_global() {
            // NOTE: Global symbols should always have a description string
            assert!(self.description.is_some());
            return self.description.clone();
        }

        // 2. Assert: GlobalSymbolRegistry does not currently contain an entry for sym.
        // 3. Return undefined.
        None
    }
}

/// The GlobalSymbolRegistry List, https://tc39.es/ecma262/#table-globalsymbolregistry-record-fields.
/// The VM roots it, so the symbols it holds live as long as the VM.
#[repr(C)]
#[derive(Trace)]
pub struct GlobalSymbolRegistry {
    header: CellHeader,
    symbols: GcRefCell<HashMap<Utf16FlyString, Gc<Symbol>>>,
}

define_cell!(GlobalSymbolRegistry, Other);

impl GlobalSymbolRegistry {
    pub fn create(vm: &Vm) -> Gc<GlobalSymbolRegistry> {
        vm.heap().allocate(|_| GlobalSymbolRegistry {
            header: CellHeader::for_class(Self::CLASS),
            symbols: GcRefCell::default(),
        })
    }

    pub fn get(&self, key: &Utf16FlyString) -> Option<Gc<Symbol>> {
        self.symbols.borrow().get(key).copied()
    }

    pub fn set(&self, vm: &Vm, key: Utf16FlyString, symbol: Gc<Symbol>) {
        self.symbols.borrow_mut(vm).insert(key, symbol);
    }
}
