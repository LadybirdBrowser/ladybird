/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::sync::OnceLock;

use ak::Utf16String;
use libgc_api::Trace;

use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::intl::abstract_operations::{
    available_named_time_zone_identifiers, canonicalize_locale_list, create_array_from_string_list,
};
use crate::runtime::intl::single_unit_identifiers::sanctioned_single_unit_identifiers;
use crate::runtime::native_function::raw_native;
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS, define_object_class};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{intrinsic, method, static_property_table, string};
use crate::runtime::symbol::{Kind as SymbolKind, Symbol};
use crate::unicode::intl as unicode;
use crate::utf16::Utf16View;

/// 8 The Intl Object, https://tc39.es/ecma402/#intl-object
#[repr(C)]
#[derive(Trace)]
pub struct Intl {
    base: Object,
    fallback_symbol: Gc<Symbol>, // [[FallbackSymbol]]
}

define_object_class!(Intl, extends: [Object], methods: {
    initialize: Intl::initialize,
    ..ORDINARY_OBJECT_METHODS
});

impl Intl {
    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<Intl> {
        realm.create_object(vm, |_| Intl {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(realm.object_prototype()),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            // The Intl object has a [[FallbackSymbol]] internal slot, which is a new %Symbol% in the current realm
            // with the [[Description]] "IntlLegacyConstructedSymbol".
            fallback_symbol: Symbol::create(
                vm,
                Some(Utf16String::from_utf8("IntlLegacyConstructedSymbol")),
                SymbolKind::Unique,
            ),
        })
    }

    pub fn fallback_symbol_if_made(realm: Gc<Realm>) -> Option<Gc<Symbol>> {
        let intl = realm.intrinsics().intl_object_if_made()?.downcast::<Intl>()?;
        Some(intl.fallback_symbol)
    }

    /// %Intl%.[[FallbackSymbol]] of the given realm.
    pub fn fallback_symbol(vm: &Vm, realm: Gc<Realm>) -> PropertyKey {
        let intl = realm
            .intrinsics()
            .intl_object(vm)
            .downcast::<Intl>()
            .expect("%Intl% is an Intl object");
        PropertyKey::from(intl.fallback_symbol)
    }

    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                // 8.1.1 Intl[ @@toStringTag ], https://tc39.es/ecma402/#sec-Intl-toStringTag
                string("@@toStringTag", "Intl"),
                intrinsic("Collator", |vm, realm| {
                    Value::from_object(realm.intrinsics().intl_collator_constructor(vm))
                }),
                intrinsic("DateTimeFormat", |vm, realm| {
                    Value::from_object(realm.intrinsics().intl_date_time_format_constructor(vm))
                }),
                intrinsic("DisplayNames", |vm, realm| {
                    Value::from_object(realm.intrinsics().intl_display_names_constructor(vm))
                }),
                intrinsic("DurationFormat", |vm, realm| {
                    Value::from_object(realm.intrinsics().intl_duration_format_constructor(vm))
                }),
                intrinsic("ListFormat", |vm, realm| {
                    Value::from_object(realm.intrinsics().intl_list_format_constructor(vm))
                }),
                intrinsic("Locale", |vm, realm| {
                    Value::from_object(realm.intrinsics().intl_locale_constructor(vm))
                }),
                intrinsic("NumberFormat", |vm, realm| {
                    Value::from_object(realm.intrinsics().intl_number_format_constructor(vm))
                }),
                intrinsic("PluralRules", |vm, realm| {
                    Value::from_object(realm.intrinsics().intl_plural_rules_constructor(vm))
                }),
                intrinsic("RelativeTimeFormat", |vm, realm| {
                    Value::from_object(realm.intrinsics().intl_relative_time_format_constructor(vm))
                }),
                intrinsic("Segmenter", |vm, realm| {
                    Value::from_object(realm.intrinsics().intl_segmenter_constructor(vm))
                }),
                method("getCanonicalLocales", raw_native!(Intl::get_canonical_locales), 1),
                method("supportedValuesOf", raw_native!(Intl::supported_values_of), 1),
            ]),
        );
    }

    // 8.3.1 Intl.getCanonicalLocales ( locales ), https://tc39.es/ecma402/#sec-intl.getcanonicallocales
    fn get_canonical_locales(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a built-in function runs in a realm");

        let locales = vm.argument(0);

        // 1. Let ll be ? CanonicalizeLocaleList(locales).
        let locale_list = canonicalize_locale_list(vm, locales)?;

        // 2. Return CreateArrayFromList(ll).
        Ok(Value::from_object(create_array_from_string_list(
            vm,
            realm,
            &locale_list,
        )))
    }

    // 8.3.2 Intl.supportedValuesOf ( key ), https://tc39.es/ecma402/#sec-intl.supportedvaluesof
    fn supported_values_of(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a built-in function runs in a realm");

        // 1. Let key be ? ToString(key).
        let key = vm.argument(0).to_utf16_string(vm)?;
        let key_view = Utf16View::of_string(&key);

        // 2. If key is "calendar", then
        let list = if key_view == "calendar" {
            // a. Let list be ! AvailableCanonicalCalendars( ).
            unicode::available_calendars()
        }
        // 3. Else if key is "collation", then
        else if key_view == "collation" {
            // a. Let list be ! AvailableCanonicalCollations( ).
            unicode::available_collations()
        }
        // 4. Else if key is "currency", then
        else if key_view == "currency" {
            // a. Let list be ! AvailableCanonicalCurrencies( ).
            unicode::available_currencies()
        }
        // 5. Else if key is "numberingSystem", then
        else if key_view == "numberingSystem" {
            // a. Let list be ! AvailableCanonicalNumberingSystems( ).
            unicode::available_number_systems()
        }
        // 6. Else if key is "timeZone", then
        else if key_view == "timeZone" {
            // a. Let list be ! AvailablePrimaryTimeZoneIdentifiers( ).
            static TIME_ZONES: OnceLock<Vec<Utf16String>> = OnceLock::new();
            TIME_ZONES.get_or_init(available_primary_time_zone_identifiers).clone()
        }
        // 7. Else if key is "unit", then
        else if key_view == "unit" {
            // a. Let list be ! AvailableCanonicalUnits( ).
            sanctioned_single_unit_identifiers()
                .iter()
                .map(|unit| Utf16String::from_utf8(unit))
                .collect()
        }
        // 8. Else,
        else {
            // a. Throw a RangeError exception.
            return vm.throw_completion(ErrorKind::RangeError, ErrorType::IntlInvalidKey, &[&key_view]);
        };

        // 9. Return CreateArrayFromList( list ).
        Ok(Value::from_object(create_array_from_string_list(vm, realm, &list)))
    }
}

// 6.5.4 AvailablePrimaryTimeZoneIdentifiers ( ), https://tc39.es/ecma402/#sec-availableprimarytimezoneidentifiers
fn available_primary_time_zone_identifiers() -> Vec<Utf16String> {
    // 1. Let records be AvailableNamedTimeZoneIdentifiers().
    let records = available_named_time_zone_identifiers();

    // 2. Let result be a new empty List.
    let mut result = Vec::new();

    // 3. For each element timeZoneIdentifierRecord of records, do
    for time_zone_identifier_record in records {
        // a. If timeZoneIdentifierRecord.[[Identifier]] is timeZoneIdentifierRecord.[[PrimaryIdentifier]], then
        if time_zone_identifier_record.identifier == time_zone_identifier_record.primary_identifier {
            // i. Append timeZoneIdentifierRecord.[[Identifier]] to result.
            result.push(time_zone_identifier_record.identifier.clone());
        }
    }

    // 4. Return result.
    result
}
