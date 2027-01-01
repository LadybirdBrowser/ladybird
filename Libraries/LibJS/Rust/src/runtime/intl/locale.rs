/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::{Cell, RefCell};

use ak::Utf16String;
use libgc_api::Trace;
use libsnapshot_rust::{Loader, Refusal, Snapshot};

use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::array::Array;
use crate::runtime::intl::abstract_operations::{
    create_array_from_string_list, expect_valid_locale, lookup_matching_locale_by_prefix,
};
use crate::runtime::object::MayInterfereWithIndexedPropertyAccess;
use crate::runtime::realm::Realm;
use crate::unicode::intl::{self as unicode, Extension, LocaleID, Weekday};
use crate::utf16::Utf16View;

/// 15 Locale Objects, https://tc39.es/ecma402/#locale-objects
#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "Intl.Locale", after = Locale::check_loaded)]
pub struct Locale {
    base: Object,
    #[gc(untraced)]
    #[snapshot("[[Locale]]")]
    locale: RefCell<Utf16String>, // [[Locale]]
    #[gc(untraced)]
    #[snapshot("[[Calendar]]")]
    calendar: RefCell<Option<Utf16String>>, // [[Calendar]]
    #[gc(untraced)]
    #[snapshot("[[CaseFirst]]")]
    case_first: RefCell<Option<Utf16String>>, // [[CaseFirst]]
    #[gc(untraced)]
    #[snapshot("[[Collation]]")]
    collation: RefCell<Option<Utf16String>>, // [[Collation]]
    #[gc(untraced)]
    #[snapshot("[[FirstDayOfWeek]]")]
    first_day_of_week: RefCell<Option<Utf16String>>, // [[FirstDayOfWeek]]
    #[gc(untraced)]
    #[snapshot("[[HourCycle]]")]
    hour_cycle: RefCell<Option<Utf16String>>, // [[HourCycle]]
    #[gc(untraced)]
    #[snapshot("[[NumberingSystem]]")]
    numbering_system: RefCell<Option<Utf16String>>, // [[NumberingSystem]]
    #[gc(untraced)]
    #[snapshot("[[Numeric]]")]
    numeric: Cell<bool>, // [[Numeric]]
    #[gc(untraced)]
    #[snapshot(made_again = "it is [[Locale]], parsed")]
    cached_locale_id: RefCell<Option<LocaleID>>,
}

define_cell!(Locale, Object, extends: [Object]);

impl Locale {
    fn check_loaded(&self, _: &mut Loader<'_>) -> Result<(), Refusal> {
        expect_valid_locale(Utf16View::of_string(&self.locale.borrow())).map(drop)
    }

    pub fn new(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>) -> Locale {
        Locale {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(prototype),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            locale: RefCell::default(),
            calendar: RefCell::default(),
            case_first: RefCell::default(),
            collation: RefCell::default(),
            first_day_of_week: RefCell::default(),
            hour_cycle: RefCell::default(),
            numbering_system: RefCell::default(),
            numeric: Cell::new(false),
            cached_locale_id: RefCell::default(),
        }
    }

    pub fn create(vm: &Vm, realm: Gc<Realm>, source_locale: Gc<Locale>, locale_tag: Utf16String) -> Gc<Locale> {
        let locale = realm.create_object(vm, |_| {
            Locale::new(vm, realm, realm.intrinsics().intl_locale_prototype(vm))
        });

        locale.set_locale(locale_tag);
        locale.calendar.replace(source_locale.calendar());
        locale.case_first.replace(source_locale.case_first());
        locale.collation.replace(source_locale.collation());
        locale.first_day_of_week.replace(source_locale.first_day_of_week());
        locale.hour_cycle.replace(source_locale.hour_cycle());
        locale.numbering_system.replace(source_locale.numbering_system());
        locale.numeric.set(source_locale.numeric());

        locale
    }

    /// The parsed [[Locale]], which is parsed the first time it is asked for.
    pub fn locale_id(&self) -> LocaleID {
        if let Some(locale_id) = self.cached_locale_id.borrow().as_ref() {
            return locale_id.clone();
        }
        let locale_id = unicode::parse_unicode_locale_id(Utf16View::of_string(&self.locale()))
            .expect("the [[Locale]] of an Intl.Locale is a Unicode locale identifier");
        self.cached_locale_id.replace(Some(locale_id.clone()));
        locale_id
    }

    pub fn locale(&self) -> Utf16String {
        self.locale.borrow().clone()
    }

    pub fn set_locale(&self, locale: Utf16String) {
        self.locale.replace(locale);
    }

    pub fn calendar(&self) -> Option<Utf16String> {
        self.calendar.borrow().clone()
    }

    pub fn set_calendar(&self, calendar: Utf16String) {
        self.calendar.replace(Some(calendar));
    }

    pub fn case_first(&self) -> Option<Utf16String> {
        self.case_first.borrow().clone()
    }

    pub fn set_case_first(&self, case_first: Utf16String) {
        self.case_first.replace(Some(case_first));
    }

    pub fn collation(&self) -> Option<Utf16String> {
        self.collation.borrow().clone()
    }

    pub fn set_collation(&self, collation: Utf16String) {
        self.collation.replace(Some(collation));
    }

    pub fn first_day_of_week(&self) -> Option<Utf16String> {
        self.first_day_of_week.borrow().clone()
    }

    pub fn set_first_day_of_week(&self, first_day_of_week: Utf16String) {
        self.first_day_of_week.replace(Some(first_day_of_week));
    }

    pub fn hour_cycle(&self) -> Option<Utf16String> {
        self.hour_cycle.borrow().clone()
    }

    pub fn set_hour_cycle(&self, hour_cycle: Utf16String) {
        self.hour_cycle.replace(Some(hour_cycle));
    }

    pub fn numbering_system(&self) -> Option<Utf16String> {
        self.numbering_system.borrow().clone()
    }

    pub fn set_numbering_system(&self, numbering_system: Utf16String) {
        self.numbering_system.replace(Some(numbering_system));
    }

    pub fn numeric(&self) -> bool {
        self.numeric.get()
    }

    pub fn set_numeric(&self, numeric: bool) {
        self.numeric.set(numeric);
    }

    /// 15.2.2 Internal slots, https://tc39.es/ecma402/#sec-intl.locale-internal-slots
    pub const fn locale_extension_keys() -> &'static [&'static str] {
        // The value of the [[LocaleExtensionKeys]] internal slot is a List that must include all elements of
        // « "ca", "co", "fw", "hc", "nu" », must additionally include any element of « "kf", "kn" » that is also an
        // element of %Intl.Collator%.[[RelevantExtensionKeys]], and must not include any other elements.
        &["ca", "co", "fw", "hc", "kf", "kn", "nu"]
    }
}

/// Whether `value` is an object with an [[InitializedLocale]] internal slot.
pub fn as_locale(value: Value) -> Option<Gc<Locale>> {
    if !value.is_object() {
        return None;
    }
    value.as_object().downcast::<Locale>()
}

/// Table 27: WeekInfo Record Fields, https://tc39.es/ecma402/#sec-weekinfooflocale
pub struct WeekInfo {
    pub first_day: u8,    // [[FirstDay]]
    pub weekend: Vec<u8>, // [[Weekend]]
}

// 15.5.5 GetLocaleVariants ( locale ), https://tc39.es/ecma402/#sec-getlocalevariants
pub fn get_locale_variants(locale: &LocaleID) -> Option<Utf16String> {
    // 1. Let baseName be GetLocaleBaseName(locale).
    let base_name = &locale.language_id;

    // 2. NOTE: Each subtag in baseName that is preceded by "-" is either a unicode_script_subtag, unicode_region_subtag,
    //    or unicode_variant_subtag, but any substring matched by unicode_variant_subtag is strictly longer than any
    //    prefix thereof which could also be matched by one of the other productions.

    // 3. Let variants be the longest suffix of baseName that starts with a "-" followed by a substring that is matched
    //    by the unicode_variant_subtag Unicode locale nonterminal. If there is no such suffix, return undefined.
    if base_name.variants.is_empty() {
        return None;
    }

    // 4. Return the substring of variants from 1.
    let views: Vec<Utf16View<'_>> = base_name.variants.iter().map(Utf16View::of_string).collect();
    Some(join_with_hyphens(&views))
}

/// Utf16String::join("-"sv, strings).
pub fn join_with_hyphens(strings: &[Utf16View<'_>]) -> Utf16String {
    let mut builder = crate::utf16::Utf16StringBuilder::new();
    for (index, string) in strings.iter().enumerate() {
        if index > 0 {
            builder.append_ascii("-");
        }
        builder.append(*string);
    }
    builder.into_utf16_string()
}

fn create_array_from_single_string(vm: &Vm, realm: Gc<Realm>, string: Utf16String) -> Gc<Array> {
    let value = Value::from_utf16_string(vm, string);
    Array::create_from(vm, realm, &[value])
}

// 15.5.9 CalendarsOfLocale ( loc ), https://tc39.es/ecma402/#sec-calendarsoflocale
pub fn calendars_of_locale(vm: &Vm, locale_object: &Locale) -> Gc<Array> {
    let realm = vm.current_realm().expect("CalendarsOfLocale runs in a realm");

    // 1. If loc.[[Calendar]] is not undefined, then
    if let Some(calendar) = locale_object.calendar() {
        // a. Return CreateArrayFromList(« loc.[[Calendar]] »).
        return create_array_from_single_string(vm, realm, calendar);
    }

    // 2. Let preference be RegionPreference(loc.[[Locale]]).
    // 3. Let region be preference.[[Region]].
    // 4. Let regionOverride be preference.[[RegionOverride]].
    // 5. If regionOverride is not undefined and calendar preference data for regionOverride are available, then
    //     a. Let lookupRegion be regionOverride.
    // 6. Else,
    //     a. Let lookupRegion be region.
    // 7. Let list be a List of unique calendar types in canonical form (6.9), sorted in descending preference of those
    //    in common use for date and time formatting in lookupRegion. The list is empty if no calendar preference data
    //    for lookupRegion is available.
    // 8. If list is empty, set list to « "gregory" ».
    let list = unicode::available_calendars_of_locale(Utf16View::of_string(&locale_object.locale()));

    // 9. Return CreateArrayFromList(list).
    create_array_from_string_list(vm, realm, &list)
}

// 15.5.7 CanonicalUnicodeSubdivision ( locale, key ), https://tc39.es/ecma402/#sec-canonicalunicodesubdivision
fn canonical_unicode_subdivision(locale_id: &LocaleID, key: &str) -> Option<Utf16String> {
    // 1. Let subdivision be UnicodeExtensionValue(locale, key).
    let key = Utf16String::from_utf8(key);
    let subdivision = locale_id.extensions.iter().find_map(|extension| match extension {
        Extension::Locale(extension) => extension
            .keywords
            .iter()
            .find(|keyword| keyword.key == key)
            .map(|keyword| keyword.value.clone()),
        _ => None,
    });

    // 2. If subdivision is EMPTY, return undefined.
    let subdivision = subdivision?;
    let subdivision = Utf16View::of_string(&subdivision);

    // 3. If subdivision cannot be matched by the unicode_subdivision_id Unicode locale nonterminal, return undefined.
    // 4. Let region be the longest prefix of subdivision matched by the unicode_region_subtag Unicode locale nonterminal.
    // NB: unicode_subdivision_id is a unicode_region_subtag followed by 1 to 4 alphanumeric characters, and a
    //     unicode_region_subtag is either 2 letters or 3 digits.
    let length = subdivision.length_in_code_units();
    let ascii_code_unit_at = |index: usize| u8::try_from(subdivision.code_unit_at(index)).unwrap_or(0);
    let is_alphanumeric = |index: usize| ascii_code_unit_at(index).is_ascii_alphanumeric();
    let region_length = if length >= 3 && (0..3).all(|index| ascii_code_unit_at(index).is_ascii_digit()) {
        3
    } else {
        2
    };
    let region = subdivision.substring_view(0, region_length.min(length));
    if !unicode::is_unicode_region_subtag(region)
        || length <= region_length
        || length > region_length + 4
        || !(region_length..length).all(is_alphanumeric)
    {
        return None;
    }

    // 5. Let regionLocale be the string-concatenation of "und-" and region.
    let mut builder = crate::utf16::Utf16StringBuilder::new();
    builder.append_ascii("und-");
    builder.append(region);
    let region_locale = builder.into_utf16_string();

    // 6. Set regionLocale to CanonicalizeUnicodeLocaleId(regionLocale).
    let region_locale = unicode::canonicalize_unicode_locale_id(Utf16View::of_string(&region_locale))?;

    // 7. Return GetLocaleRegion(regionLocale).
    unicode::parse_unicode_locale_id(Utf16View::of_string(&region_locale))?
        .language_id
        .region
}

// 15.5.10 CollationsOfLocale ( loc ), https://tc39.es/ecma402/#sec-collationsoflocale
pub fn collations_of_locale(vm: &Vm, locale_object: &Locale) -> Gc<Array> {
    let realm = vm.current_realm().expect("CollationsOfLocale runs in a realm");

    // 1. If loc.[[Collation]] is not undefined, then
    if let Some(collation) = locale_object.collation() {
        // a. Return CreateArrayFromList(« loc.[[Collation]] »).
        return create_array_from_single_string(vm, realm, collation);
    }

    // 2. Let match be LookupMatchingLocaleByPrefix(%Intl.Collator%.[[AvailableLocales]], « loc.[[Locale]] »).
    let matched = lookup_matching_locale_by_prefix(&[locale_object.locale()]);

    // 3. If match is not undefined, then
    let mut list = if let Some(matched) = matched {
        // a. Let foundLocale be match.[[locale]].
        // b. Let foundLocaleData be %Intl.Collator%.[[SortLocaleData]].[[<foundLocale>]].
        // c. Let list be a copy of foundLocaleData.[[co]].
        let mut list = unicode::available_collations_of_locale(Utf16View::of_string(&matched.locale));

        // d. Assert: list[0] is null.
        // e. Remove the first element from list.
        // NB: Our [[co]] lists contain "default" in place of null.
        let default_collation = Utf16String::from_utf8("default");
        list.retain(|collation| *collation != default_collation);
        list
    }
    // 4. Else,
    else {
        // a. Let list be « "emoji", "eor" ».
        vec![Utf16String::from_utf8("emoji"), Utf16String::from_utf8("eor")]
    };

    // 5. Let sorted be a copy of list, sorted according to lexicographic code unit order.
    list.sort();

    // 6. Return CreateArrayFromList(sorted).
    create_array_from_string_list(vm, realm, &list)
}

// 15.5.11 HourCyclesOfLocale ( loc ), https://tc39.es/ecma402/#sec-hourcyclesoflocale
pub fn hour_cycles_of_locale(vm: &Vm, locale_object: &Locale) -> Gc<Array> {
    let realm = vm.current_realm().expect("HourCyclesOfLocale runs in a realm");

    // 1. If loc.[[HourCycle]] is not undefined, then
    if let Some(hour_cycle) = locale_object.hour_cycle() {
        // a. Return CreateArrayFromList(« loc.[[HourCycle]] »).
        return create_array_from_single_string(vm, realm, hour_cycle);
    }

    // 2. Let preference be RegionPreference(loc.[[Locale]]).
    // 3. If preference.[[RegionOverride]] is not undefined, let preferredRegions be « preference.[[RegionOverride]],
    //    preference.[[Region]] »; else let preferredRegions be « preference.[[Region]] ».
    // 4. Let hourCycles be a new empty List.
    // 5. Let language be GetLocaleLanguage(loc.[[Locale]]).
    // 6. For each String region of preferredRegions, do
    //     a. Let locale be the string-concatenation of language, "-", and region.
    //     b. If hourCycles is empty and time data for locale locale are available, then
    //         i. Set hourCycles to a List of unique hour cycle identifiers, which must be lower case Strings indicating
    //            either the 12-hour format ("h11", "h12") or the 24-hour format ("h23", "h24"), sorted in descending
    //            preference of those in common use for date and time formatting in locale locale.
    //     c. If hourCycles is empty and time data for region region are available, then
    //         i. Set hourCycles to a List of unique hour cycle identifiers, which must be lower case Strings indicating
    //            either the 12-hour format ("h11", "h12") or the 24-hour format ("h23", "h24"), sorted in descending
    //            preference of those in common use for date and time formatting in region region.
    // 7. If hourCycles is empty, set hourCycles to « "h23" ».
    // NB: ICU applies the "rg" region override and the likely subtags of the locale itself, but it does not look at
    //     the "sd" subdivision. So when the locale has no region subtag, we give it the region of its subdivision.
    let mut locale = locale_object.locale();
    let mut locale_id = locale_object.locale_id();
    if locale_id.language_id.region.is_none()
        && let Some(region) = canonical_unicode_subdivision(&locale_id, "sd")
    {
        locale_id.language_id.region = Some(region);
        locale = locale_id.to_utf16_string();
    }
    let hour_cycles = unicode::available_hour_cycles_of_locale(Utf16View::of_string(&locale));

    // 8. Return CreateArrayFromList(hourCycles).
    create_array_from_string_list(vm, realm, &hour_cycles)
}

// 15.5.12 NumberingSystemsOfLocale ( loc ), https://tc39.es/ecma402/#sec-numberingsystemsoflocale
pub fn numbering_systems_of_locale(vm: &Vm, locale_object: &Locale) -> Gc<Array> {
    let realm = vm.current_realm().expect("NumberingSystemsOfLocale runs in a realm");

    // 1. If loc.[[NumberingSystem]] is not undefined, then
    if let Some(numbering_system) = locale_object.numbering_system() {
        // a. Return CreateArrayFromList(« loc.[[NumberingSystem]] »).
        return create_array_from_single_string(vm, realm, numbering_system);
    }

    // 2. Let match be LookupMatchingLocaleByPrefix(%Intl.NumberFormat%.[[AvailableLocales]], « loc.[[Locale]] »).
    let matched = lookup_matching_locale_by_prefix(&[locale_object.locale()]);

    // 3. If match is not undefined, then
    let numbering_system = matched
        .and_then(|matched| {
            // a. Let foundLocale be match.[[locale]].
            // b. Let foundLocaleData be %Intl.NumberFormat%.[[LocaleData]].[[<foundLocale>]].
            // c. Let numberingSystems be foundLocaleData.[[nu]].
            let numbering_systems = unicode::available_number_systems_of_locale(Utf16View::of_string(&matched.locale));

            // d. Let list be « numberingSystems[0] ».
            numbering_systems.into_iter().next()
        })
        // 4. Else,
        //     a. Let list be « "latn" ».
        .unwrap_or_else(|| Utf16String::from_utf8("latn"));

    // 5. Return CreateArrayFromList(list).
    create_array_from_single_string(vm, realm, numbering_system)
}

// 15.5.13 TimeZonesOfLocale ( loc ), https://tc39.es/ecma402/#sec-timezonesoflocale
pub fn time_zones_of_locale(vm: &Vm, locale_object: &Locale) -> Value {
    let realm = vm.current_realm().expect("TimeZonesOfLocale runs in a realm");

    // 1. Let region be GetLocaleRegion(loc.[[Locale]]).
    let locale_id = locale_object.locale_id();

    // 2. If region is undefined, return undefined.
    let Some(region) = &locale_id.language_id.region else {
        return Value::UNDEFINED;
    };

    // 3. Let list be a List of unique canonical time zone identifiers, which must be String values indicating a
    //    canonical Zone name of the IANA Time Zone Database, of those in common use in region. The list is empty if no
    //    time zones are commonly used in region. The list is sorted according to lexicographic code unit order.
    let list = unicode::available_time_zones_in_region(Utf16View::of_string(region));

    // 4. Return CreateArrayFromList( list ).
    Value::from_object(create_array_from_string_list(vm, realm, &list))
}

// 15.5.14 TextDirectionOfLocale ( loc ), https://tc39.es/ecma402/#sec-textdirectionoflocale
pub fn text_direction_of_locale(locale_object: &Locale) -> Option<&'static str> {
    // 1. Let locale be loc.[[Locale]].
    let locale = locale_object.locale();

    // 2. Let script be GetLocaleScript(locale).
    let locale_id = locale_object.locale_id();

    // 3. If script is undefined, then
    let script = if let Some(script) = locale_id.language_id.script {
        script
    } else {
        // a. Let maximal be the result of the Add Likely Subtags algorithm applied to locale. If an error is signaled, return undefined.
        let maximal = unicode::add_likely_subtags(Utf16View::of_string(&locale))?;

        // b. Set script to GetLocaleScript(maximal).
        let script = unicode::parse_unicode_locale_id(Utf16View::of_string(&maximal))?
            .language_id
            .script;

        // c. If script is undefined, return undefined.
        script?
    };

    // 4. If the default general ordering of characters within a line in script is right-to-left, return "rtl".
    // 5. If the default general ordering of characters within a line in script is left-to-right, return "ltr".
    // 6. Return undefined.
    unicode::is_script_right_to_left(Utf16View::of_string(&script))
        .map(|right_to_left| if right_to_left { "rtl" } else { "ltr" })
}

struct FirstDayStringAndValue {
    weekday: &'static str,
    string: &'static str,
    value: u8,
}

// Table 26: Weekday String and Value, https://tc39.es/ecma402/#table-locale-weekday-string-value
const WEEKDAY_STRING_AND_VALUE: [FirstDayStringAndValue; 8] = [
    FirstDayStringAndValue {
        weekday: "0",
        string: "sun",
        value: 7,
    },
    FirstDayStringAndValue {
        weekday: "1",
        string: "mon",
        value: 1,
    },
    FirstDayStringAndValue {
        weekday: "2",
        string: "tue",
        value: 2,
    },
    FirstDayStringAndValue {
        weekday: "3",
        string: "wed",
        value: 3,
    },
    FirstDayStringAndValue {
        weekday: "4",
        string: "thu",
        value: 4,
    },
    FirstDayStringAndValue {
        weekday: "5",
        string: "fri",
        value: 5,
    },
    FirstDayStringAndValue {
        weekday: "6",
        string: "sat",
        value: 6,
    },
    FirstDayStringAndValue {
        weekday: "7",
        string: "sun",
        value: 7,
    },
];

// 15.5.15 WeekdayToUValue ( fw ), https://tc39.es/ecma402/#sec-weekdaytouvalue
pub fn weekday_to_u_value(weekday: Utf16View<'_>) -> Utf16String {
    // 1. For each row of Table 26, except the header row, in table order, do
    for row in &WEEKDAY_STRING_AND_VALUE {
        // a. Let w be the Weekday value of the current row.
        // b. Let s be the String value of the current row.
        // c. If fw is equal to w, return s.
        if weekday == row.weekday {
            return Utf16String::from_utf8(row.string);
        }
    }

    // 2. Return fw.
    weekday.to_utf16_string()
}

// 15.5.16 WeekdayUValueToNumber ( fw ), https://tc39.es/ecma402/#sec-weekdayuvaluetonumber
pub fn weekday_u_value_to_number(weekday: Utf16View<'_>) -> Option<u8> {
    // 1. For each row of Table 26, except the header row, in table order, do
    for row in &WEEKDAY_STRING_AND_VALUE {
        // a. Let s be the String value of the current row.
        // b. Let v be the Value value of the current row.
        // c. If fw is equal to s, return v.
        if weekday == row.string {
            return Some(row.value);
        }
    }

    // 2. Return undefined.
    None
}

fn weekday_to_integer(weekday: Option<Weekday>, fallback: Weekday) -> u8 {
    // NB: This fallback will be used if the ICU data lookup failed. Its value should be that of the default region
    //     ("001") in the CLDR.
    match weekday.unwrap_or(fallback) {
        Weekday::Monday => 1,
        Weekday::Tuesday => 2,
        Weekday::Wednesday => 3,
        Weekday::Thursday => 4,
        Weekday::Friday => 5,
        Weekday::Saturday => 6,
        Weekday::Sunday => 7,
    }
}

fn weekend_of_locale(weekend_days: &[Weekday]) -> Vec<u8> {
    let mut weekend: Vec<u8> = weekend_days
        .iter()
        .map(|&day| weekday_to_integer(Some(day), day))
        .collect();
    weekend.sort_unstable();
    weekend
}

// 15.5.17 WeekInfoOfLocale ( loc ), https://tc39.es/ecma402/#sec-weekinfooflocale
pub fn week_info_of_locale(locale_object: &Locale) -> WeekInfo {
    // 1. Let locale be loc.[[Locale]].
    let locale = locale_object.locale();

    // 2. Let r be a Record whose fields are defined by Table 27, with values based on locale.
    let locale_week_info = unicode::week_info_of_locale(Utf16View::of_string(&locale));

    let mut week_info = WeekInfo {
        first_day: weekday_to_integer(locale_week_info.first_day_of_week, Weekday::Monday),
        weekend: weekend_of_locale(&locale_week_info.weekend_days),
    };

    let mut first_day_of_week = None;

    if let Some(first_day_of_week_string) = locale_object.first_day_of_week() {
        // 3. Let fws be loc.[[FirstDayOfWeek]].
        // 4. Let fw be WeekdayUValueToNumber(fws).
        first_day_of_week = weekday_u_value_to_number(Utf16View::of_string(&first_day_of_week_string));
    }

    // 5. If fw is not undefined, then
    if let Some(first_day_of_week) = first_day_of_week {
        // a. Set r.[[FirstDay]] to fw.
        week_info.first_day = first_day_of_week;
    }

    // 6. Return r.
    week_info
}
