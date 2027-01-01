/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Strings, symbols and BigInts, and the variables that no object has.

use ak::{Utf16FlyString, Utf16String};
use libsnapshot_rust::stream::size_of_text;
use libsnapshot_rust::{Field, Kind, Refusal, SnapshotField, Wire};

use super::kinds::{KindWithHead, header};
use super::loader::{RealmLoader, next_cell};
use super::writer::RealmWriter;
use super::{expect, fields};
use crate::layout::cell::Gc;
use crate::layout::value::Value;
use crate::runtime::big_int::BigInt;
use crate::runtime::completion::Must;
use crate::runtime::environment::InitializeBindingHint;
use crate::runtime::global_environment::GlobalEnvironment;
use crate::runtime::intl::intl::Intl;
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::symbol::{self, Symbol, WellKnownSymbol};
use crate::utf16::Utf16View;

/// A kind whose heads have all that there is to know about a cell.
const fn kind_without_records(
    name: &'static str,
    make: unsafe fn(&mut libsnapshot_rust::Loader<'_>) -> Result<libsnapshot_rust::AnyCell, Refusal>,
) -> Kind {
    Kind {
        name,
        fields: Vec::new,
        write: |_, _| {},
        holds_weakly: false,
        make,
        read: |_, _| Ok(()),
        after_load: |_, _| Ok(()),
    }
}

/// The realm that is saved, and the one that it is loaded into.
pub static REALM: Kind = Kind {
    write: |cell, writer| {
        if header(cell).downcast() != Some(RealmWriter::of(writer).realm) {
            writer.refuse("another realm");
        }
    },
    ..kind_without_records("Realm", |loader| next_cell(loader, &REALM))
};

pub const REALM_WITH_HEAD: KindWithHead = KindWithHead {
    kind: &REALM,
    write_head: |_, _, output| output.boolean(true),
    make: |loader, input| {
        input.boolean()?;
        Ok(loader.realm.upcast())
    },
};

/// However the engine puts a string together, the file has its code units.
pub static STRING: Kind = Kind {
    write: |cell, writer| {
        let string: Gc<PrimitiveString> = header(cell).downcast().expect("it is a string");
        let size_of_strings = &RealmWriter::of(writer).size_of_strings;
        // NB: A string that is still in parts needs memory to be in one piece, and each code unit has at least a byte.
        if writer.has_space_for(size_of_strings.get() + string.length_in_utf16_code_units()) {
            let size = size_of_text(string.utf16_string_view().as_units());
            size_of_strings.set(size_of_strings.get() + size);
            writer.has_space_for(size_of_strings.get());
        }
    },
    ..kind_without_records("String", |loader| next_cell(loader, &STRING))
};

pub const STRING_WITH_HEAD: KindWithHead = KindWithHead {
    kind: &STRING,
    write_head: |cell, _, output| {
        let string: Gc<PrimitiveString> = cell.downcast().expect("it is a string");
        output.text(string.utf16_string_view().as_units());
    },
    make: |loader, input| Ok(PrimitiveString::create(loader.vm, input.text()?).upcast()),
};

/// Where a symbol comes from, which says how to find or make it.
mod origin_of_symbol {
    /// Every VM has the symbol, by its number.
    pub const WELL_KNOWN: u8 = 0;
    /// `Symbol.for()` gives the symbol to everybody who knows its description.
    pub const REGISTRY: u8 = 1;
    pub const SCRIPT: u8 = 2;
    /// A private name of a class.
    pub const PRIVATE: u8 = 3;
    /// %Intl%.[[FallbackSymbol]], which each realm has one of.
    pub const INTL_FALLBACK: u8 = 4;
}

pub static SYMBOL: Kind = kind_without_records("Symbol", |loader| next_cell(loader, &SYMBOL));

pub const SYMBOL_WITH_HEAD: KindWithHead = KindWithHead {
    kind: &SYMBOL,
    write_head: |cell, writer, output| {
        let symbol: Gc<Symbol> = cell.downcast().expect("it is a symbol");
        if let Some(well_known) = symbol.well_known_symbol() {
            output.byte(origin_of_symbol::WELL_KNOWN);
            return output.byte(well_known as u8);
        }
        if Intl::fallback_symbol_if_made(writer.realm) == Some(symbol) {
            return output.byte(origin_of_symbol::INTL_FALLBACK);
        }
        output.byte(if symbol.is_global() {
            origin_of_symbol::REGISTRY
        } else if symbol.is_private() {
            origin_of_symbol::PRIVATE
        } else {
            origin_of_symbol::SCRIPT
        });
        output.boolean(symbol.description().is_some());
        if let Some(description) = symbol.description() {
            output.text(Utf16View::of_string(description).as_units());
        }
    },
    make: |loader, input| {
        let (vm, origin) = (loader.vm, input.byte()?);
        if origin == origin_of_symbol::WELL_KNOWN {
            let well_known = WellKnownSymbol::ALL.get(usize::from(input.byte()?));
            let well_known = well_known.ok_or_else(|| Refusal::damaged("there is no such well-known symbol"))?;
            return Ok(vm.well_known_symbols().get(*well_known).upcast());
        }
        if origin == origin_of_symbol::INTL_FALLBACK {
            return Ok(Intl::fallback_symbol(vm, loader.realm).as_symbol().upcast());
        }
        let description: Option<Utf16String> = input.boolean()?.then(|| input.text()).transpose()?;
        let symbol = match (origin, description) {
            (origin_of_symbol::REGISTRY, Some(description)) => {
                let registry = vm.global_symbol_registry();
                let key = Utf16FlyString::from_utf16_string(&description);
                registry.get(&key).unwrap_or_else(|| {
                    let symbol = Symbol::create(vm, Some(description), symbol::Kind::Global);
                    registry.set(vm, key, symbol);
                    symbol
                })
            }
            (origin_of_symbol::SCRIPT, description) => Symbol::create(vm, description, symbol::Kind::Unique),
            (origin_of_symbol::PRIVATE, None) => Symbol::create_private(vm),
            _ => return Err(Refusal::damaged("a symbol has an unknown origin")),
        };
        Ok(symbol.upcast())
    },
};

pub static BIGINT: Kind = kind_without_records("BigInt", |loader| next_cell(loader, &BIGINT));

pub const BIGINT_WITH_HEAD: KindWithHead = KindWithHead {
    kind: &BIGINT,
    write_head: |cell, _, output| {
        let bigint: Gc<BigInt> = cell.downcast().expect("it is a BigInt");
        output.boolean(bigint.is_negative());
        output.length_and_bytes(&bigint.magnitude_to_bytes_be());
    },
    make: |loader, input| {
        let (is_negative, magnitude) = (input.boolean()?, input.length_and_bytes()?);
        Ok(BigInt::create_from_magnitude_bytes_be(loader.vm, is_negative, magnitude).upcast())
    },
};

/// The global environment of the realm. What `var` and functions declare is in the global object, and this has the rest.
pub static GLOBAL_ENVIRONMENT: Kind = Kind {
    fields: || {
        vec![Field::new(
            "[[DeclarativeRecord]]",
            Wire::list(Wire::Record(vec![
                Field::new("name", Wire::Unsigned),
                Field::new("is mutable", Wire::Boolean),
                Field::new("value, if it is initialized", Wire::optional(Value::wire())),
            ])),
        )]
    },
    write: |cell, writer| {
        let environment: Gc<GlobalEnvironment> = header(cell).downcast().expect("the kind has only this cell");
        let context = RealmWriter::of(writer);
        if environment != context.realm.global_environment() {
            writer.refuse("another realm");
        }
        let bindings = environment.declarative_record().describe_bindings(context.defer_gc);
        writer.write_unsigned(bindings.len() as u64);
        for binding in bindings.iter() {
            writer.enter_entry(|| Utf16View::of_fly_string(&binding.name).to_utf8());
            fields::write_name(&binding.name, writer);
            writer.write_boolean(binding.is_mutable);
            binding.value.write(writer);
        }
    },
    read: |cell, loader| {
        let environment: Gc<GlobalEnvironment> = header(cell).downcast().expect("the kind has only this cell");
        let vm = RealmLoader::of(loader).vm;
        for _ in 0..loader.read_count()? {
            let (name, is_mutable) = (fields::read_name(loader)?, loader.read_boolean()?);
            expect(
                !environment.has_lexical_declaration(&name),
                "two variables have the same name",
            )?;
            match is_mutable {
                true => environment.create_mutable_binding(vm, &name, false).must(),
                false => environment.create_immutable_binding(vm, &name, true).must(),
            }
            if let Some(value) = Option::<Value>::read(loader)? {
                let hint = InitializeBindingHint::Normal;
                environment.initialize_binding(vm, &name, value, hint).must();
            }
        }
        Ok(())
    },
    ..kind_without_records("GlobalEnvironment", |loader| next_cell(loader, &GLOBAL_ENVIRONMENT))
};

pub const GLOBAL_ENVIRONMENT_WITH_HEAD: KindWithHead = KindWithHead {
    kind: &GLOBAL_ENVIRONMENT,
    write_head: |_, _, output| output.boolean(true),
    make: |loader, input| {
        input.boolean()?;
        Ok(loader.realm.global_environment().upcast())
    },
};
