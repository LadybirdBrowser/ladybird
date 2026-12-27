/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use liballocator::Vector;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use ak::{Utf16FlyString, Utf16String};
use libgc_api::Trace;
use libjs_abi::Builtin;

use crate::bytecode::executable::StaticPropertyLookupCacheSite as CacheSite;
use crate::gc::class::{GcCell, define_cell};
use crate::gc::root::MarkedVec;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::function_object::RawNativeFunction;
use crate::layout::object::Object;
use crate::layout::property_lookup_cache::PropertyLookupCache;
use crate::layout::value::Value;
use crate::layout_forward::RawNativeFunctionPointer;
use crate::runtime::abstract_operations::{
    TemplateMatch, append_replacement_part, append_substitution_with_captures, call_function_object,
    call_native_function_with_steps, checked_js_string_length_sum, construct, length_of_array_like,
    max_js_string_length, replace_with_template, species_constructor,
};
use crate::runtime::array::Array;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Must, Throw, ThrowCompletionOr};
use crate::runtime::ecmascript_regex::{EcmaScriptRegex, MatchPair, MatchResult};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::native_function::raw_native;
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS, define_object_class};
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::property_attributes::{Attribute, DEFAULT_ATTRIBUTES, PropertyAttributes};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::prototype_object::{this_object, typed_this_object};
use crate::runtime::realm::Realm;
use crate::runtime::realm_watchpoints;
use crate::runtime::regexp_constructor::{RegExpConstructor, is_raw_native_function_running};
use crate::runtime::regexp_legacy_static_properties::{
    LegacyCaptureSlots, invalidate_legacy_regexp_static_properties, update_legacy_regexp_static_properties,
};
use crate::runtime::regexp_object::{
    NEW_REGEXP_OBJECT_LAST_INDEX_OFFSET, REGEXP_FLAGS_WITH_CHARACTERS, RegExpFlags, RegExpObject, compile_flags_for,
    parse_regex_pattern, regexp_create_of_strings,
};
use crate::runtime::regexp_string_iterator::RegExpStringIterator;
use crate::runtime::string_prototype::{SubstringList, code_point_at};
use crate::runtime::symbol::Symbol;
use crate::runtime::value::same_value;
use crate::u32_from_usize;
use crate::utf16::MAX_STRING_LENGTH;
use crate::utf16::{Utf16StringBuilder, Utf16View, concatenate};

fn contains_code_unit(string: &Utf16String, code_unit: u8) -> bool {
    Utf16View::of_string(string)
        .code_units()
        .any(|unit| unit == u16::from(code_unit))
}

fn cache(vm: &Vm, site: CacheSite) -> &PropertyLookupCache {
    vm.static_property_lookup_cache(site)
}

pub(crate) static TEST_FUNCTION: RawNativeFunctionPointer = raw_native!(RegExpPrototype::test);

/// The methods of %RegExp.prototype% that String.prototype.match, matchAll, replace, search and split call, which
/// primordial_properties_are_unchanged() looks for.
pub(crate) static SYMBOL_MATCH_FUNCTION: RawNativeFunctionPointer = raw_native!(RegExpPrototype::symbol_match);
pub(crate) static SYMBOL_MATCH_ALL_FUNCTION: RawNativeFunctionPointer = raw_native!(RegExpPrototype::symbol_match_all);
pub(crate) static SYMBOL_REPLACE_FUNCTION: RawNativeFunctionPointer = raw_native!(RegExpPrototype::symbol_replace);
pub(crate) static SYMBOL_SEARCH_FUNCTION: RawNativeFunctionPointer = raw_native!(RegExpPrototype::symbol_search);
pub(crate) static SYMBOL_SPLIT_FUNCTION: RawNativeFunctionPointer = raw_native!(RegExpPrototype::symbol_split);

/// The getter of RegExp.prototype.flags, which primordial_properties_are_unchanged() looks for.
static FLAGS_GETTER: RawNativeFunctionPointer = raw_native!(RegExpPrototype::flags);

macro_rules! define_regexp_flag_getters {
    ($($flag:ident, $flag_name:ident, $property_name:ident, $getter_static:ident, $flags_cache:ident;)*) => {
        $(
            /// The getter of this flag, which primordial_properties_are_unchanged() looks for.
            pub(crate) static $getter_static: RawNativeFunctionPointer = raw_native!(RegExpPrototype::$flag_name);
        )*

        impl RegExpPrototype {
            fn define_flag_accessors(object: &Object, vm: &Vm, realm: Gc<Realm>) {
                $(
                    object.define_native_accessor(
                        vm,
                        realm,
                        &NAMES.$property_name,
                        $getter_static,
                        None,
                        PropertyAttributes::new(Attribute::CONFIGURABLE),
                    );
                )*
            }

            $(
                fn $flag_name(vm: &Vm) -> ThrowCompletionOr<Value> {
                    let realm = vm.current_realm().expect("a builtin runs in a realm");
                    // 1. If Type(R) is not Object, throw a TypeError exception.
                    let regexp_object = this_object(vm)?;
                    // 2. If R does not have an [[OriginalFlags]] internal slot, then
                    let Some(typed_regexp_object) = regexp_object.downcast::<RegExpObject>() else {
                        // a. If SameValue(R, %RegExp.prototype%) is true, return undefined.
                        if same_value(
                            Value::from_object(regexp_object),
                            Value::from_object(realm.intrinsics().regexp_prototype(vm)),
                        ) {
                            return Ok(Value::UNDEFINED);
                        }
                        // b. Otherwise, throw a TypeError exception.
                        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"RegExp"]);
                    };
                    // 3. Let flags be R.[[OriginalFlags]].
                    let flags = typed_regexp_object.flag_bits();
                    // 4. If flags contains codeUnit, return true.
                    // 5. Return false.
                    Ok(Value::from_bool(flags.has(RegExpFlags::$flag)))
                }
            )*

            /// Appends the character of each flag whose property is truthy on `regexp_object`, as steps 4 to 19 of
            /// get RegExp.prototype.flags do.
            fn append_truthy_flags(
                vm: &Vm,
                regexp_object: Gc<Object>,
                builder: &mut Utf16StringBuilder,
            ) -> ThrowCompletionOr<()> {
                $(
                    {
                        let flag_value = regexp_object.get_with_cache(
                            vm,
                            &NAMES.$property_name,
                            cache(vm, CacheSite::$flags_cache),
                        )?;
                        if flag_value.to_boolean() {
                            builder.append_code_unit(u16::from(flag_character(RegExpFlags::$flag)));
                        }
                    }
                )*
                Ok(())
            }

            fn every_flag_has_its_intrinsic_getter(vm: &Vm, regexp_prototype: &Object) -> bool {
                $(
                    if !has_intrinsic_getter(regexp_prototype, &NAMES.$property_name, vm, $getter_static) {
                        return false;
                    }
                )*
                true
            }
        }
    };
}

fn flag_character(flag: RegExpFlags) -> u8 {
    REGEXP_FLAGS_WITH_CHARACTERS
        .iter()
        .find(|(candidate, _)| *candidate == flag)
        .map(|(_, flag_character)| *flag_character)
        .expect("every flag has a character")
}

// 22.2.6.3 get RegExp.prototype.dotAll, https://tc39.es/ecma262/#sec-get-regexp.prototype.dotAll
// 22.2.6.5 get RegExp.prototype.global, https://tc39.es/ecma262/#sec-get-regexp.prototype.global
// 22.2.6.6 get RegExp.prototype.hasIndices, https://tc39.es/ecma262/#sec-get-regexp.prototype.hasIndices
// 22.2.6.7 get RegExp.prototype.ignoreCase, https://tc39.es/ecma262/#sec-get-regexp.prototype.ignorecase
// 22.2.6.10 get RegExp.prototype.multiline, https://tc39.es/ecma262/#sec-get-regexp.prototype.multiline
// 22.2.6.15 get RegExp.prototype.sticky, https://tc39.es/ecma262/#sec-get-regexp.prototype.sticky
// 22.2.6.18 get RegExp.prototype.unicode, https://tc39.es/ecma262/#sec-get-regexp.prototype.unicode
// 22.2.6.19 get RegExp.prototype.unicodeSets, https://tc39.es/ecma262/#sec-get-regexp.prototype.unicodesets
define_regexp_flag_getters! {
    HAS_INDICES, has_indices, hasIndices, HAS_INDICES_GETTER, RegExpPrototypeFlagsHasIndices;
    GLOBAL, global, global, GLOBAL_GETTER, RegExpPrototypeFlagsGlobal;
    IGNORE_CASE, ignore_case, ignoreCase, IGNORE_CASE_GETTER, RegExpPrototypeFlagsIgnoreCase;
    MULTILINE, multiline, multiline, MULTILINE_GETTER, RegExpPrototypeFlagsMultiline;
    DOT_ALL, dot_all, dotAll, DOT_ALL_GETTER, RegExpPrototypeFlagsDotAll;
    UNICODE, unicode, unicode, UNICODE_GETTER, RegExpPrototypeFlagsUnicode;
    UNICODE_SETS, unicode_sets, unicodeSets, UNICODE_SETS_GETTER, RegExpPrototypeFlagsUnicodeSets;
    STICKY, sticky, sticky, STICKY_GETTER, RegExpPrototypeFlagsSticky;
}

/// %RegExp.prototype%.
#[repr(C)]
#[derive(Trace)]
pub struct RegExpPrototype {
    base: Object,
}

define_object_class!(RegExpPrototype, extends: [Object], methods: {
    initialize: RegExpPrototype::initialize,
    ..ORDINARY_OBJECT_METHODS
});

// Non-standard abstraction around steps used by multiple prototypes.
fn increment_last_index(
    vm: &Vm,
    regexp_object: Gc<Object>,
    string: Utf16View<'_>,
    unicode: bool,
) -> ThrowCompletionOr<()> {
    // Let thisIndex be ℝ(? ToLength(? Get(rx, "lastIndex"))).
    let last_index_value = regexp_object.get_with_cache(
        vm,
        &NAMES.lastIndex,
        cache(vm, CacheSite::RegExpIncrementLastIndexGetLastIndex),
    )?;
    let mut last_index = last_index_value.to_length(vm)?;

    // Let nextIndex be AdvanceStringIndex(S, thisIndex, fullUnicode).
    last_index = advance_string_index(string, last_index, unicode);

    // Perform ? Set(rx, "lastIndex", 𝔽(nextIndex), true).
    regexp_object.set_with_cache(
        vm,
        &NAMES.lastIndex,
        Value::from_f64(last_index as f64),
        cache(vm, CacheSite::RegExpIncrementLastIndexSetLastIndex),
    )
}

pub(crate) struct RegexCacheKey {
    pub(crate) pattern: Utf16String,
    pub(crate) flags: RegExpFlags,
}

impl PartialEq for RegexCacheKey {
    fn eq(&self, other: &Self) -> bool {
        self.flags == other.flags && self.pattern == other.pattern
    }
}

impl Eq for RegexCacheKey {}

impl Hash for RegexCacheKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Utf16View::of_string(&self.pattern).hash(state);
        state.write_u8(self.flags.bits());
    }
}

/// The compiled regexes of the VM by pattern and flags, so that RegExp objects of one pattern share one. Compiled
/// regexes hold no cells. A regex stays for as long as a RegExp object holds it, and one collection longer.
#[derive(Default)]
pub struct RegexCache {
    regexes: RefCell<HashMap<RegexCacheKey, Rc<EcmaScriptRegex>, foldhash::fast::RandomState>>,
}

impl RegexCache {
    pub(crate) fn get(&self, key: &RegexCacheKey) -> Option<Rc<EcmaScriptRegex>> {
        self.regexes.borrow().get(key).cloned()
    }

    pub(crate) fn insert(&self, key: RegexCacheKey, regex: Rc<EcmaScriptRegex>) {
        self.regexes.borrow_mut().insert(key, regex);
    }

    /// Lets go of every regex, for a process that is short of memory.
    pub(crate) fn clear(&self) {
        let mut regexes = self.regexes.borrow_mut();
        regexes.clear();
        regexes.shrink_to_fit();
    }

    /// Lets go of the regexes that only the cache holds. RegExp objects that die in a collection let go of theirs when
    /// they are swept, after this runs, so their regexes go at the next collection.
    pub(crate) fn remove_unused(&self) {
        self.regexes.borrow_mut().retain(|_, regex| Rc::strong_count(regex) > 1);
    }
}

/// get_or_compile_regex(): the compiled regex of a RegExp object, which is compiled the first time it is asked for.
/// Returns None if there is too little stack left to compile it. Its pattern is valid, so nothing else can go wrong.
fn get_or_compile_regex(vm: &Vm, regexp_object: &RegExpObject) -> Option<Rc<EcmaScriptRegex>> {
    // Fast path: check the inline cache on the RegExpObject.
    if let Some(cached) = regexp_object.cached_regex() {
        return Some(cached);
    }

    let flag_bits = regexp_object.flag_bits();
    let key = RegexCacheKey {
        pattern: regexp_object.pattern(),
        flags: flag_bits,
    };

    if let Some(cached) = vm.regex_cache().get(&key) {
        regexp_object.set_cached_regex(Some(Rc::clone(&cached)));
        return Some(cached);
    }

    let unicode = flag_bits.has(RegExpFlags::UNICODE);
    let unicode_sets = flag_bits.has(RegExpFlags::UNICODE_SETS);

    // Normalize non-ASCII code units to ASCII escapes before compiling the pattern.
    let mut pattern_code_units = Vector::new();
    Utf16View::of_string(&key.pattern).append_to(&mut pattern_code_units);
    let normalized_pattern = parse_regex_pattern(&pattern_code_units, unicode, unicode_sets).ok()?;

    let compiled =
        EcmaScriptRegex::compile(Utf16View::Utf16(&normalized_pattern), compile_flags_for(flag_bits)).ok()?;

    let compiled = Rc::new(compiled);
    vm.regex_cache().insert(key, Rc::clone(&compiled));
    regexp_object.set_cached_regex(Some(Rc::clone(&compiled)));
    Some(compiled)
}

struct ExecWithLastIndexResult {
    result: MatchResult,
    effective_last_index: usize,
}

fn exec_with_unicode_last_index(
    compiled_regex: &EcmaScriptRegex,
    utf16_view: Utf16View<'_>,
    last_index: usize,
    unicode_mode: bool,
) -> ExecWithLastIndexResult {
    let exec_at = |index: usize| ExecWithLastIndexResult {
        result: compiled_regex.exec(utf16_view, index),
        effective_last_index: index,
    };

    if !unicode_mode || last_index == 0 || last_index >= utf16_view.length_in_code_units() {
        return exec_at(last_index);
    }

    let current = utf16_view.code_unit_at(last_index);
    let previous = utf16_view.code_unit_at(last_index - 1);
    if !((0xDC00..=0xDFFF).contains(&current) && (0xD800..=0xDBFF).contains(&previous)) {
        return exec_at(last_index);
    }

    // 13.b. Let inputIndex be the index into input of the character that was obtained from element lastIndex of string.
    exec_at(last_index - 1)
}

fn legacy_capture_slots(compiled_regex: &EcmaScriptRegex, n_capture_groups: u32) -> LegacyCaptureSlots {
    LegacyCaptureSlots::new(n_capture_groups as usize, |slot| capture_slot(compiled_regex, slot))
}

/// Capture slot `slot` of the last exec, or -1 for a group that did not participate.
fn capture_slot(compiled_regex: &EcmaScriptRegex, slot: usize) -> i32 {
    let Some(capture) = compiled_regex.capture(u32_from_usize(slot / 2)) else {
        return -1;
    };
    let index = if slot.is_multiple_of(2) {
        capture.start
    } else {
        capture.end
    };
    index as i32
}

/// The length of a string of `length` code units and `more` after them, or None where it is longer than the longest
/// string.
fn js_string_length_sum(length: usize, more: usize) -> Option<usize> {
    length.checked_add(more).filter(|&sum| sum <= max_js_string_length())
}

fn throw_backtrack_limit_exceeded<T>(vm: &Vm) -> ThrowCompletionOr<T> {
    vm.throw_completion(ErrorKind::InternalError, ErrorType::RegExpBacktrackLimitExceeded, &[])
}

fn index_value(index: usize) -> Value {
    Value::from_f64(index as f64)
}

fn substring(vm: &Vm, string: Gc<PrimitiveString>, start: usize, length: usize) -> Value {
    Value::from_string(PrimitiveString::create_from_substring(vm, string, start, length))
}

fn indices_pair(vm: &Vm, realm: Gc<Realm>, start: usize, end: usize) -> Value {
    let pair = Array::create(vm, realm, 2, None).must();
    pair.indexed_put(0, index_value(start), DEFAULT_ATTRIBUTES);
    pair.indexed_put(1, index_value(end), DEFAULT_ATTRIBUTES);
    Value::from_object(pair)
}

// 22.2.7.2 RegExpBuiltinExec ( R, S ), https://tc39.es/ecma262/#sec-regexpbuiltinexec
// 22.2.7.2 RegExpBuiltInExec ( R, S ), https://github.com/tc39/proposal-regexp-legacy-features#regexpbuiltinexec--r-s-
/// RegExpBuiltinExec(R, S) where it runs no code and throws nothing: for a RegExp object R that still has the shape it
/// was created with, whose one property is a writable lastIndex, and whose lastIndex is a number. `None` for other
/// values, and where matching exceeds the backtracking limit, which happens before anything observable.
#[cfg(feature = "jit")]
pub(crate) fn regexp_builtin_exec_running_no_code(vm: &Vm, value: Value, string: Gc<PrimitiveString>) -> Option<Value> {
    if !value.is_object() {
        return None;
    }
    let object = value.as_object();
    let realm = vm.current_realm().expect("RegExpBuiltinExec runs in a realm");
    if object.shape() != realm.intrinsics().new_regexp_object_shape(vm)
        || !object.get_direct(NEW_REGEXP_OBJECT_LAST_INDEX_OFFSET).is_number()
    {
        return None;
    }
    let regexp_object = object.downcast::<RegExpObject>()?;
    regexp_builtin_exec(vm, regexp_object, string).ok()
}

/// A match RegExpBuiltinExec found, with the compiled pattern whose capture buffer holds its captures.
struct BuiltinMatch {
    compiled_regex: Rc<EcmaScriptRegex>,
    match_index: usize,
    end_index: usize,
}

/// Matching that ran into the backtracking limit, where RegExpBuiltinExec throws an InternalError.
pub(crate) struct BacktrackLimitExceeded;

/// Why RegExpBuiltinExec throws an InternalError instead of matching to the end. The error is not made yet, and nothing
/// has changed.
enum MatchFailure {
    BacktrackLimitExceeded,
    /// There was too little stack left to compile the pattern.
    OutOfStack,
}

impl MatchFailure {
    #[cold]
    fn throw<T>(self, vm: &Vm) -> ThrowCompletionOr<T> {
        match self {
            Self::BacktrackLimitExceeded => throw_backtrack_limit_exceeded(vm),
            Self::OutOfStack => vm.throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]),
        }
    }
}

/// Why the fast path of RegExp.prototype[@@replace] or [@@split] stops short of its result: the steps throw, or matching
/// ran into the backtracking limit, where they throw an InternalError, which is not made yet. What the steps have
/// changed before that is left to throw() (see `StateAtLimit`), so that a helper of JIT code that stops there has
/// changed nothing.
pub(crate) enum Stop {
    Throw(Throw),
    BacktrackLimitExceeded(StateAtLimit),
}

/// What the steps of @@replace and @@split have changed by the time matching runs into the backtracking limit after
/// earlier matches: the legacy static properties are those of the last match, and lastIndex of a global RegExp object
/// is where @@replace was to match next.
#[derive(Default)]
// NB: Offsets are u32, as strings are shorter than that, so that the results of the fast paths stay small.
pub(crate) struct StateAtLimit {
    legacy_match: Option<LegacyMatch>,
    last_index: Option<u32>,
}

/// The legacy static properties a match has left, which a fast path sets only once it can no longer stop.
pub(crate) enum LegacyMatch {
    Update {
        constructor: Gc<RegExpConstructor>,
        string: Gc<PrimitiveString>,
        start: u32,
        end: u32,
        captures: LegacyCaptureSlots,
    },
    /// A match of a RegExp object without the legacy features, of the realm of the constructor.
    Invalidate(Gc<RegExpConstructor>),
}

impl LegacyMatch {
    fn update(&self) {
        match self {
            Self::Update {
                constructor,
                string,
                start,
                end,
                captures,
            } => {
                update_legacy_regexp_static_properties(*constructor, *string, *start as usize, *end as usize, captures);
            }
            Self::Invalidate(constructor) => invalidate_legacy_regexp_static_properties(*constructor),
        }
    }
}

impl From<Throw> for Stop {
    fn from(throw: Throw) -> Self {
        Self::Throw(throw)
    }
}

impl Stop {
    /// The completion of the steps, which have set lastIndex of `regexp_object`, the RegExp object of the fast path,
    /// where they set it.
    fn throw(self, vm: &Vm, regexp_object: Gc<Object>) -> Throw {
        match self {
            Self::Throw(throw) => throw,
            Self::BacktrackLimitExceeded(StateAtLimit {
                legacy_match,
                last_index,
            }) => {
                if let Some(legacy_match) = legacy_match {
                    legacy_match.update();
                }
                if let Some(last_index) = last_index {
                    regexp_object.replace_direct(
                        vm,
                        NEW_REGEXP_OBJECT_LAST_INDEX_OFFSET,
                        index_value(last_index as usize),
                    );
                }
                throw_backtrack_limit_exceeded::<()>(vm).unwrap_err()
            }
        }
    }
}

fn regexp_builtin_exec(
    vm: &Vm,
    regexp_object: Gc<RegExpObject>,
    string: Gc<PrimitiveString>,
) -> ThrowCompletionOr<Value> {
    let builtin_match = regexp_builtin_match(vm, regexp_object, string)?;
    Ok(regexp_builtin_exec_result(vm, regexp_object, string, builtin_match))
}

/// The result of RegExpBuiltinExec(R, S) that found `builtin_match`: the match array, or null where it found none.
// NB: Inlined into RegExpBuiltinExec, which is the common caller.
#[inline(always)]
fn regexp_builtin_exec_result(
    vm: &Vm,
    regexp_object: Gc<RegExpObject>,
    string: Gc<PrimitiveString>,
    builtin_match: Option<BuiltinMatch>,
) -> Value {
    let Some(BuiltinMatch {
        compiled_regex,
        match_index,
        end_index,
    }) = builtin_match
    else {
        return Value::NULL;
    };
    let realm = vm.current_realm().expect("RegExpBuiltinExec runs in a realm");
    let has_indices = regexp_object.flag_bits().has(RegExpFlags::HAS_INDICES);
    let n_capture_groups = compiled_regex.capture_count();
    let named_groups = compiled_regex.named_groups();

    let array = Array::create_with_premade_shape(vm, realm, realm.intrinsics().regexp_builtin_exec_array_shape());
    // OPTIMIZATION: The match and the captures are consecutive default data properties, so they are written into
    //               packed indexed storage of the final length directly.
    array.set_indexed_property_elements_to_undefined(n_capture_groups + 1);

    // "index" property.
    array.initialize_direct(
        realm.intrinsics().regexp_builtin_exec_array_index_offset(),
        index_value(match_index),
    );

    // "input" property.
    array.initialize_direct(
        realm.intrinsics().regexp_builtin_exec_array_input_offset(),
        Value::from_string(string),
    );

    // NB: The groups slot holds undefined until it is set below, so that the array never exposes an unset slot.
    array.initialize_direct(
        realm.intrinsics().regexp_builtin_exec_array_groups_offset(),
        Value::UNDEFINED,
    );

    // Element 0: the full match substring.
    array.set_packed_indexed_element(0, substring(vm, string, match_index, end_index - match_index));

    let has_groups = !named_groups.is_empty();
    let mut groups = if has_groups {
        Value::from_object(Object::create(vm, realm, None))
    } else {
        Value::UNDEFINED
    };

    // "groups" property.
    array.initialize_direct(realm.intrinsics().regexp_builtin_exec_array_groups_offset(), groups);

    // Track which group names have been matched (non-undefined) to handle duplicate names.
    let mut matched_group_names: HashSet<Utf16FlyString> = HashSet::new();

    for i in 1..=n_capture_groups {
        let captured_value = match compiled_regex.capture(i) {
            Some(capture) => substring(vm, string, capture.start, capture.length()),
            None => Value::UNDEFINED,
        };

        array.set_packed_indexed_element(i, captured_value);

        // Named groups: find by linear scan (typically very few named groups).
        for named_group in named_groups {
            if named_group.index == i {
                let group_name = &named_group.name;
                if matched_group_names.contains(group_name) {
                    // Name already matched with a non-undefined value; skip.
                    break;
                }
                if !captured_value.is_undefined() {
                    matched_group_names.insert(group_name.clone());
                }
                groups
                    .as_object()
                    .create_data_property_or_throw(vm, &PropertyKey::from(group_name.clone()), captured_value)
                    .must();
                break;
            }
        }
    }

    // Ensure named groups are enumerated in source order.
    if has_groups {
        let original_groups = groups;
        groups = Value::from_object(Object::create(vm, realm, None));

        for named_group in named_groups {
            let group_name = PropertyKey::from(named_group.name.clone());
            let value = original_groups.as_object().get_without_side_effects(vm, &group_name);
            groups
                .as_object()
                .create_data_property_or_throw(vm, &group_name, value)
                .must();
        }

        array
            .set_with_cache(
                vm,
                &NAMES.groups,
                groups,
                cache(vm, CacheSite::RegExpBuiltinExecSetGroups),
            )
            .must();
    }

    // hasIndices ("d" flag).
    if has_indices {
        let indices_array = Array::create(vm, realm, 0, None).must();
        // Index 0: full match
        indices_array.indexed_put(0, indices_pair(vm, realm, match_index, end_index), DEFAULT_ATTRIBUTES);
        for i in 1..=n_capture_groups {
            let index_pair = match compiled_regex.capture(i) {
                Some(capture) => indices_pair(vm, realm, capture.start, capture.end),
                None => Value::UNDEFINED,
            };
            indices_array.indexed_put(i, index_pair, DEFAULT_ATTRIBUTES);
        }

        let indices_groups = if has_groups {
            Value::from_object(Object::create(vm, realm, None))
        } else {
            Value::UNDEFINED
        };
        if has_groups {
            let mut matched_index_group_names: HashSet<Utf16FlyString> = HashSet::new();
            for named_group in named_groups {
                let group_name = &named_group.name;
                if matched_index_group_names.contains(group_name) {
                    continue;
                }
                if let Some(capture) = compiled_regex.capture(named_group.index) {
                    matched_index_group_names.insert(group_name.clone());
                    let pair = indices_pair(vm, realm, capture.start, capture.end);
                    indices_groups
                        .as_object()
                        .create_data_property_or_throw(vm, &PropertyKey::from(group_name.clone()), pair)
                        .must();
                } else {
                    indices_groups
                        .as_object()
                        .create_data_property_or_throw(vm, &PropertyKey::from(group_name.clone()), Value::UNDEFINED)
                        .must();
                }
            }
        }

        indices_array
            .create_data_property_or_throw(vm, &NAMES.groups, indices_groups)
            .must();
        array
            .create_data_property_or_throw(vm, &NAMES.indices, Value::from_object(indices_array))
            .must();
    }

    Value::from_object(array)
}

/// The steps of RegExpBuiltinExec up to building the match array: the match, if there is one, with lastIndex and the
/// legacy static properties updated for it.
fn regexp_builtin_match(
    vm: &Vm,
    regexp_object: Gc<RegExpObject>,
    string: Gc<PrimitiveString>,
) -> ThrowCompletionOr<Option<BuiltinMatch>> {
    regexp_builtin_match_or_failure(vm, regexp_object, string)?.or_else(|failure| failure.throw(vm))
}

/// regexp_builtin_match(), which gives a MatchFailure where the steps throw an InternalError, before it has changed
/// anything.
// 22.2.7.2 RegExpBuiltinExec ( regexp, string ), https://tc39.es/ecma262/#sec-regexpbuiltinexec
// NB: Inlined into regexp_builtin_match(), which is the common caller.
#[inline(always)]
fn regexp_builtin_match_or_failure(
    vm: &Vm,
    regexp_object: Gc<RegExpObject>,
    string: Gc<PrimitiveString>,
) -> ThrowCompletionOr<Result<Option<BuiltinMatch>, MatchFailure>> {
    let realm = vm.current_realm().expect("RegExpBuiltinExec runs in a realm");
    let regexp_as_object: Gc<Object> = regexp_object.upcast();

    // 1. Let length be the length of string.
    let length = string.length_in_utf16_code_units() as u64;

    // 2. Let lastIndex be ℝ(? ToLength(! Get(regexp, "lastIndex"))).
    // OPTIMIZATION: An object with the shape every RegExp object of the realm starts with has lastIndex as its only own
    //               property, a writable data property, so Get and Set of lastIndex read and write its slot.
    let initial_shape = realm.intrinsics().new_regexp_object_shape(vm);
    let last_index_value = if regexp_as_object.shape() == initial_shape {
        regexp_as_object.get_direct(NEW_REGEXP_OBJECT_LAST_INDEX_OFFSET)
    } else {
        regexp_as_object.get_with_cache(
            vm,
            &NAMES.lastIndex,
            cache(vm, CacheSite::RegExpBuiltinExecGetLastIndex),
        )?
    };
    let mut last_index = last_index_value.to_length(vm)?;
    // ToLength can run code that gives the object another shape.
    let set_last_index = |value: Value, site: CacheSite| -> ThrowCompletionOr<()> {
        if regexp_as_object.shape() == initial_shape {
            regexp_as_object.replace_direct(vm, NEW_REGEXP_OBJECT_LAST_INDEX_OFFSET, value);
            return Ok(());
        }
        regexp_as_object.set_with_cache(vm, &NAMES.lastIndex, value, cache(vm, site))
    };

    // 3. Let flags be regexp.[[OriginalFlags]].
    let flag_bits = regexp_object.flag_bits();

    // 4. If flags contains "g", let global be true; else let global be false.
    let global = flag_bits.has(RegExpFlags::GLOBAL);

    // 5. If flags contains "y", let sticky be true; else let sticky be false.
    let sticky = flag_bits.has(RegExpFlags::STICKY);

    // 6. If flags contains "d", let hasIndices be true; else let hasIndices be false.
    // NB: The array creation path reads hasIndices.

    // 7. If global is false and sticky is false, set lastIndex to 0.
    if !global && !sticky {
        last_index = 0;
    }

    // 8. Let matcher be regexp.[[RegExpMatcher]].
    // NB: Compilation is lazy until a match is possible.

    // 9. If flags contains "u" or flags contains "v", let fullUnicode be true; else let fullUnicode be false.
    let full_unicode = flag_bits.has(RegExpFlags::UNICODE) || flag_bits.has(RegExpFlags::UNICODE_SETS);

    // 10. Let matchSucceeded be false.

    // 11. If fullUnicode is true, let input be StringToCodePoints(string); else let input be a List whose elements are the code units that are the elements of string.

    // 12. NOTE: Each element of input is considered to be a character.
    // NB: LibRegex decodes the UTF-16 input as it matches.

    // 13. Repeat, while matchSucceeded is false,
    // 13.a. If lastIndex > length, then
    if last_index > length {
        // 13.a.i. If global is true or sticky is true, then
        if sticky || global {
            // 13.a.i.1. Perform ? Set(regexp, "lastIndex", +0𝔽, true).
            set_last_index(Value::from_i32(0), CacheSite::RegExpBuiltinExecResetLastIndexPastEnd)?;
        }

        // 13.a.ii. Return null.
        return Ok(Ok(None));
    }
    let last_index = last_index as usize;

    let Some(compiled_regex) = get_or_compile_regex(vm, &regexp_object) else {
        return Ok(Err(MatchFailure::OutOfStack));
    };

    // 13.c. Let result be matcher(input, inputIndex).
    let utf16_view = string.utf16_string_view();
    let exec_result = exec_with_unicode_last_index(&compiled_regex, utf16_view, last_index, full_unicode);
    if exec_result.result == MatchResult::LimitExceeded {
        return Ok(Err(MatchFailure::BacktrackLimitExceeded));
    }
    let mut matched = exec_result.result == MatchResult::Match;

    // For sticky mode, the match must start at exactly lastIndex.
    if matched && sticky && compiled_regex.capture(0).map(|found| found.start) != Some(exec_result.effective_last_index)
    {
        matched = false;
    }

    // 13.d. If result is failure, then
    // 13.d.i. If sticky is true, then
    // 13.d.i.1. Perform ? Set(regexp, "lastIndex", +0𝔽, true).
    // 13.d.i.2. Return null.
    // 13.d.ii. Set lastIndex to AdvanceStringIndex(string, lastIndex, fullUnicode).
    // NB: LibRegex advances through all candidates before reporting failure.
    if !matched {
        if sticky || global {
            set_last_index(Value::from_i32(0), CacheSite::RegExpBuiltinExecResetLastIndexNoMatch)?;
        }
        return Ok(Ok(None));
    }

    // 13.e. Else,
    // 13.e.i. Assert: result is a MatchState.
    // 13.e.ii. If fullUnicode is true, set lastIndex to GetStringIndex(string, inputIndex).
    // 13.e.iii. Set matchSucceeded to true.

    // 14. Let endIndex be result.[[EndIndex]].
    // 15. If fullUnicode is true, set endIndex to GetStringIndex(string, endIndex).
    // NB: LibRegex reports both boundaries in UTF-16 code units.
    let MatchPair {
        start: match_index,
        end: end_index,
    } = compiled_regex.whole_match();

    // 16. If global is true or sticky is true, then
    if global || sticky {
        // a. Perform ? Set(regexp, "lastIndex", 𝔽(endIndex), true).
        set_last_index(index_value(end_index), CacheSite::RegExpBuiltinExecSetLastIndex)?;
    }

    // 17. Let capturingGroupsCount be the number of elements in result.[[Captures]].
    let n_capture_groups = compiled_regex.capture_count();

    // NB: Nothing between here and the legacy static property updates at the end of RegExpBuiltinExec is observable.
    let needs_legacy = regexp_object.legacy_features_enabled() && realm == regexp_object.realm();
    if needs_legacy {
        let legacy_captures = legacy_capture_slots(&compiled_regex, n_capture_groups);
        update_legacy_regexp_static_properties(
            realm.intrinsics().regexp_constructor(vm),
            string,
            match_index,
            end_index,
            &legacy_captures,
        );
    } else if realm == regexp_object.realm() {
        invalidate_legacy_regexp_static_properties(realm.intrinsics().regexp_constructor(vm));
    }

    Ok(Ok(Some(BuiltinMatch {
        compiled_regex,
        match_index,
        end_index,
    })))
}

/// The capture slots of the matches RegExpPrototype::find_replace_matches_natively() found, slots_per_match of them for
/// every match, -1 for captures that did not participate.
struct NativeReplaceMatches {
    slots: Vec<i32>,
    slots_per_match: usize,
}

// 22.2.7.1 RegExpExec ( R, S ), https://tc39.es/ecma262/#sec-regexpexec
pub fn regexp_exec(vm: &Vm, regexp_object: &Object, string: Gc<PrimitiveString>) -> ThrowCompletionOr<Value> {
    // 1. Let exec be ? Get(R, "exec").
    let exec = regexp_object.get_with_cache(vm, &NAMES.exec, cache(vm, CacheSite::RegExpExecExec))?;

    let typed_regexp_object = regexp_object.as_gc().downcast::<RegExpObject>();

    // 2. If IsCallable(exec) is true, then
    if exec.is_function() {
        let exec_function = exec.as_function();
        if let Some(typed_regexp_object) = typed_regexp_object
            && exec_function.realm() == vm.current_realm()
            && exec_function.builtin() == Some(Builtin::RegExpPrototypeExec)
        {
            return regexp_builtin_exec(vm, typed_regexp_object, string);
        }

        // a. Let result be ? Call(exec, R, « S »).
        let result = call_function_object(
            vm,
            exec_function,
            Value::from_object(regexp_object.as_gc()),
            &[Value::from_string(string)],
        )?;

        // b. If Type(result) is neither Object nor Null, throw a TypeError exception.
        if !result.is_object() && !result.is_null() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOrNull, &[&result]);
        }

        // c. Return result.
        return Ok(result);
    }

    // 3. Perform ? RequireInternalSlot(R, [[RegExpMatcher]]).
    let Some(typed_regexp_object) = typed_regexp_object else {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"RegExp"]);
    };

    // 4. Return ? RegExpBuiltinExec(R, S).
    regexp_builtin_exec(vm, typed_regexp_object, string)
}

// 22.2.7.3 AdvanceStringIndex ( S, index, unicode ), https://tc39.es/ecma262/#sec-advancestringindex
pub fn advance_string_index(string: Utf16View<'_>, index: u64, unicode: bool) -> u64 {
    // 1. Assert: index ≤ 2^53 - 1.

    // 2. If unicode is false, return index + 1.
    if !unicode {
        return index + 1;
    }

    // 3. Let length be the length of S.
    // 4. If index + 1 ≥ length, return index + 1.
    if index + 1 >= string.length_in_code_units() as u64 {
        return index + 1;
    }

    // 5. Let cp be CodePointAt(S, index).
    let code_point = code_point_at(string, index as usize);

    // 6. Return index + cp.[[CodeUnitCount]].
    index + code_point.code_unit_count as u64
}

/// A replacement string without $ substitution patterns, which GetSubstitution gives as it is, as the fast path of
/// @@replace needs. Whether a string is one is the cheapest test of whether that fast path applies, so it comes first.
#[derive(Clone, Copy)]
pub(crate) struct LiteralReplacement<'a>(Utf16View<'a>);

impl<'a> LiteralReplacement<'a> {
    pub(crate) fn new(replace_string: Utf16View<'a>) -> Option<Self> {
        (!replace_string.contains_code_unit(u16::from(b'$'))).then_some(Self(replace_string))
    }
}

/// The steps from step 4 on of RegExp.prototype[@@match], [@@matchAll] or [@@search], on the RegExp object and the
/// string, in the realm of the method.
pub(crate) type SymbolMethodSteps = fn(&Vm, Gc<Realm>, Gc<Object>, Gc<PrimitiveString>) -> ThrowCompletionOr<Value>;

/// What a fast path of RegExp.prototype[@@match], [@@matchAll] or [@@search] leaves to the steps of the method where it
/// cannot finish them. It has changed nothing then, so that what fails before the steps, such as the call of the method
/// at the stack limit, fails as it would without it.
pub(crate) enum HandOver {
    /// The steps from step 4 on.
    Steps,
    /// RegExpBuiltinExec(R, S) of the RegExp object R that the steps come to from step 4 on, where R is unmodified:
    /// reading its lastIndex may run code, which has to run in the frame of the method.
    BuiltinExec(Gc<RegExpObject>),
    /// The InternalError that the steps throw where matching runs into the backtracking limit.
    BacktrackLimitExceeded,
}

impl From<MatchFailure> for HandOver {
    fn from(failure: MatchFailure) -> Self {
        match failure {
            MatchFailure::BacktrackLimitExceeded => Self::BacktrackLimitExceeded,
            // NB: The steps try to compile the pattern again, and throw if that fails there too.
            MatchFailure::OutOfStack => Self::Steps,
        }
    }
}

impl HandOver {
    /// Takes what is left in the frame of the method, of S `string`: its result, or None where its steps from step 4
    /// on are left.
    fn take_up_to_steps(self, vm: &Vm, string: Gc<PrimitiveString>) -> ThrowCompletionOr<Option<Value>> {
        match self {
            Self::Steps => Ok(None),
            Self::BuiltinExec(regexp) => regexp_builtin_exec(vm, regexp, string).map(Some),
            Self::BacktrackLimitExceeded => throw_backtrack_limit_exceeded(vm),
        }
    }

    /// Takes what is left of the symbol method `symbol` of %RegExp.prototype% of `realm`, called on `regexp_object`
    /// and `string`, in a frame of the method, as String.prototype.match, matchAll and search would call it. There the
    /// method is the builtin of the realm, whose steps from step 4 on are `steps`.
    pub(crate) fn take_in_frame_of(
        self,
        vm: &Vm,
        realm: Gc<Realm>,
        symbol: Gc<Symbol>,
        regexp_object: Gc<Object>,
        string: Gc<PrimitiveString>,
        steps: SymbolMethodSteps,
    ) -> ThrowCompletionOr<Value> {
        let method = own_property_value(&realm.intrinsics().regexp_prototype(vm), &PropertyKey::from(symbol))
            .and_then(|method| method.as_function().downcast::<RawNativeFunction>())
            .expect("the symbol methods of %RegExp.prototype% are the builtins of the realm");
        call_native_function_with_steps(
            vm,
            method,
            Value::from_object(regexp_object),
            &[Value::from_string(string)],
            |vm| match self.take_up_to_steps(vm, string)? {
                Some(result) => Ok(result),
                None => steps(vm, realm, regexp_object, string),
            },
        )
    }
}

/// The value of the own property `name` of `object`, if it has one.
fn own_property_value(object: &Object, name: &PropertyKey) -> Option<Value> {
    let metadata = object.shape().lookup(name)?;
    Some(object.get_direct(metadata.offset))
}

/// Whether `object` has an own accessor property `name` whose getter is `intrinsic_getter`.
fn has_intrinsic_getter(
    object: &Object,
    name: &PropertyKey,
    vm: &Vm,
    intrinsic_getter: RawNativeFunctionPointer,
) -> bool {
    let Some(accessor) = own_property_value(object, name).filter(|value| value.is_accessor()) else {
        return false;
    };
    accessor
        .as_accessor()
        .getter_is_raw_native_function(vm, intrinsic_getter)
}

impl RegExpPrototype {
    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<RegExpPrototype> {
        realm.create_prototype_object(vm, |_| RegExpPrototype {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(realm.object_prototype()),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
        })
    }

    fn initialize(object: &Object, vm: &Vm, realm: Gc<Realm>) {
        let names = &NAMES;
        let symbols = vm.well_known_symbols();

        let attributes = PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE);
        object.define_native_function(
            vm,
            realm,
            &names.toString,
            raw_native!(RegExpPrototype::to_string),
            0,
            attributes,
            None,
        );
        object.define_native_function(vm, realm, &names.test, TEST_FUNCTION, 1, attributes, None);
        object.define_native_function(
            vm,
            realm,
            &names.exec,
            raw_native!(RegExpPrototype::exec),
            1,
            attributes,
            Some(Builtin::RegExpPrototypeExec),
        );
        object.define_native_function(
            vm,
            realm,
            &names.compile,
            raw_native!(RegExpPrototype::compile),
            2,
            attributes,
            None,
        );

        object.define_native_function(
            vm,
            realm,
            &PropertyKey::from(symbols.match_),
            SYMBOL_MATCH_FUNCTION,
            1,
            attributes,
            None,
        );
        object.define_native_function(
            vm,
            realm,
            &PropertyKey::from(symbols.match_all),
            SYMBOL_MATCH_ALL_FUNCTION,
            1,
            attributes,
            None,
        );
        object.define_native_function(
            vm,
            realm,
            &PropertyKey::from(symbols.replace),
            SYMBOL_REPLACE_FUNCTION,
            2,
            attributes,
            Some(Builtin::RegExpPrototypeReplace),
        );
        object.define_native_function(
            vm,
            realm,
            &PropertyKey::from(symbols.search),
            SYMBOL_SEARCH_FUNCTION,
            1,
            attributes,
            None,
        );
        object.define_native_function(
            vm,
            realm,
            &PropertyKey::from(symbols.split),
            SYMBOL_SPLIT_FUNCTION,
            2,
            attributes,
            Some(Builtin::RegExpPrototypeSplit),
        );

        object.define_native_accessor(
            vm,
            realm,
            &names.flags,
            FLAGS_GETTER,
            None,
            PropertyAttributes::new(Attribute::CONFIGURABLE),
        );
        object.define_native_accessor(
            vm,
            realm,
            &names.source,
            raw_native!(RegExpPrototype::source),
            None,
            PropertyAttributes::new(Attribute::CONFIGURABLE),
        );

        Self::define_flag_accessors(object, vm, realm);
    }

    // The below predicates guard the fast paths the way other engines do: They check the object, and rely on a watchpoint
    // set of the realm for the properties of %RegExp.prototype% and %RegExp% that the algorithms would read (see
    // `realm_watchpoints::regexp_primordial_properties_are_unchanged()`).

    // Whether %RegExp.prototype% and %RegExp% have the properties the realm made them with, of all that the fast paths
    // below skip reading:
    // - exec, the intrinsic of this realm. The intrinsic exec of another realm would run there, and update the legacy
    //   statics of that realm.
    // - get RegExp.prototype.flags, which reads every flag off the receiver, and the getter of each flag.
    // - @@match, @@matchAll, @@replace, @@search and @@split, the intrinsics of this realm, which String.prototype.match,
    //   matchAll, replace, replaceAll, search and split call, and IsRegExp finds @@match of the splitter that @@split
    //   constructs.
    // - constructor and %RegExp%[@@species], which SpeciesConstructor(rx, %RegExp%) reads.
    pub(crate) fn primordial_properties_are_unchanged(vm: &Vm, realm: Gc<Realm>) -> bool {
        let regexp_prototype = realm.intrinsics().regexp_prototype(vm);
        let regexp_constructor = realm.intrinsics().regexp_constructor(vm);

        let Some(exec_function) = own_property_value(&regexp_prototype, &NAMES.exec) else {
            return false;
        };
        if !exec_function.is_function()
            || exec_function.as_function().builtin() != Some(Builtin::RegExpPrototypeExec)
            || exec_function.as_function().realm() != Some(realm)
        {
            return false;
        }

        if !has_intrinsic_getter(&regexp_prototype, &NAMES.flags, vm, FLAGS_GETTER)
            || !Self::every_flag_has_its_intrinsic_getter(vm, &regexp_prototype)
        {
            return false;
        }

        for (symbol, method) in Self::symbol_methods(vm) {
            let Some(function) = own_property_value(&regexp_prototype, &PropertyKey::from(symbol)) else {
                return false;
            };
            if !function.is_function()
                || function.as_function().realm() != Some(realm)
                || !is_raw_native_function_running(vm, function.as_function(), method)
            {
                return false;
            }
        }

        let Some(constructor) = own_property_value(&regexp_prototype, &NAMES.constructor) else {
            return false;
        };
        if !constructor.is_object() || constructor.as_object() != regexp_constructor.upcast::<Object>() {
            return false;
        }

        regexp_constructor.has_intrinsic_symbol_species_getter(vm)
    }

    /// The symbols of the methods of %RegExp.prototype% that primordial_properties_are_unchanged() checks, with their
    /// native functions.
    pub(crate) fn symbol_methods(vm: &Vm) -> [(Gc<Symbol>, RawNativeFunctionPointer); 5] {
        let symbols = vm.well_known_symbols();
        [
            (symbols.match_, SYMBOL_MATCH_FUNCTION),
            (symbols.match_all, SYMBOL_MATCH_ALL_FUNCTION),
            (symbols.replace, SYMBOL_REPLACE_FUNCTION),
            (symbols.search, SYMBOL_SEARCH_FUNCTION),
            (symbols.split, SYMBOL_SPLIT_FUNCTION),
        ]
    }

    /// The properties of %RegExp.prototype% whose values primordial_properties_are_unchanged() checks.
    pub(crate) fn primordial_property_keys() -> [&'static PropertyKey; 11] {
        let names = &NAMES;
        [
            &names.exec,
            &names.constructor,
            &names.flags,
            &names.hasIndices,
            &names.global,
            &names.ignoreCase,
            &names.multiline,
            &names.dotAll,
            &names.unicode,
            &names.unicodeSets,
            &names.sticky,
        ]
    }

    /// The RegExp object `value` is, if the fast paths of the methods of RegExp objects take it: a RegExp object that
    /// still has the shape a RegExp object of this realm is made with, while the properties of the prototype that the
    /// fast paths skip reading are as the realm made them. That shape carries this realm's intrinsic prototype and has
    /// lastIndex, writable, as its one own property, so nothing of the object's own shadows exec, a flag, constructor
    /// or a symbol method, and writing lastIndex never throws.
    /// OPTIMIZATION: One comparison of the shape confirms all of that, where asking for each would cost a lookup.
    // NB: Inlined into the builtins, which ask before anything else.
    #[inline(always)]
    pub(crate) fn unmodified_regexp(vm: &Vm, realm: Gc<Realm>, value: Value) -> Option<Gc<RegExpObject>> {
        Self::regexp_with_initial_shape(realm, value)
            .filter(|_| realm_watchpoints::regexp_primordial_properties_are_unchanged(vm, realm))
    }

    /// unmodified_regexp() for JIT code, which takes only what the realm already knows: finding out whether the
    /// properties of the prototype are as the realm made them starts watching them, and that changes the shapes of
    /// %RegExp.prototype% and %RegExp% (see `realm_watchpoints::regexp_primordial_properties_are_known_unchanged()`).
    #[inline(always)]
    pub(crate) fn known_unmodified_regexp(realm: Gc<Realm>, value: Value) -> Option<Gc<RegExpObject>> {
        Self::regexp_with_initial_shape(realm, value)
            .filter(|_| realm_watchpoints::regexp_primordial_properties_are_known_unchanged(realm))
    }

    /// The RegExp object `value` is, if it has the shape a RegExp object of this realm is made with. A realm makes that
    /// shape for its first RegExp object that it creates or matches with, and there is no such object before.
    #[inline(always)]
    fn regexp_with_initial_shape(realm: Gc<Realm>, value: Value) -> Option<Gc<RegExpObject>> {
        if !value.is_object() {
            return None;
        }
        let object = value.as_object();
        if Some(object.shape()) != realm.intrinsics().new_regexp_object_shape_if_made() {
            return None;
        }
        object.downcast::<RegExpObject>()
    }

    /// Whether ToLength(? Get(R, "lastIndex")) runs no code and throws nothing, for a RegExp object that
    /// unmodified_regexp() takes, whose lastIndex is where its shape has it: for a number or a string there.
    fn reading_last_index_is_unobservable(regexp_object: &Object) -> bool {
        let last_index = regexp_object.get_direct(NEW_REGEXP_OBJECT_LAST_INDEX_OFFSET);
        last_index.is_number() || last_index.is_string()
    }

    // 22.2.6.11 RegExp.prototype [ @@replace ] reads flags, writes lastIndex back when the pattern is global, and reads
    // it again to advance past an empty match.
    fn replace_is_fast_and_non_observable(vm: &Vm, realm: Gc<Realm>, regexp_object: &Object) -> bool {
        Self::unmodified_regexp(vm, realm, Value::from_object(regexp_object.as_gc())).is_some()
            && Self::reading_last_index_is_unobservable(regexp_object)
    }

    // 22.2.6.16 RegExp.prototype.test goes thru RegExpExec, which reads exec, and on into RegExpBuiltinExec, which coerces
    // lastIndex. Flags reach that algorithm from [[OriginalFlags]]. For global and sticky patterns the initial shape
    // also guarantees that writing lastIndex cannot invoke user code.
    fn test_is_fast_and_non_observable(vm: &Vm, realm: Gc<Realm>, regexp_object: &Object) -> bool {
        Self::unmodified_regexp(vm, realm, Value::from_object(regexp_object.as_gc())).is_some()
            && Self::reading_last_index_is_unobservable(regexp_object)
    }

    // 22.2.6.2 RegExp.prototype.exec ( string ), https://tc39.es/ecma262/#sec-regexp.prototype.exec
    fn exec(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let R be the this value.
        // 2. Perform ? RequireInternalSlot(R, [[RegExpMatcher]]).
        let regexp_object = typed_this_object::<RegExpObject>(vm, "RegExp")?;

        // 3. Let S be ? ToString(string).
        let string = vm.argument(0).to_primitive_string(vm)?;

        // 4. Return ? RegExpBuiltinExec(R, S).
        regexp_builtin_exec(vm, regexp_object, string)
    }

    // 22.2.6.4 get RegExp.prototype.flags, https://tc39.es/ecma262/#sec-get-regexp.prototype.flags
    fn flags(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let R be the this value.
        // 2. If Type(R) is not Object, throw a TypeError exception.
        let regexp_object = this_object(vm)?;

        // 3. Let result be the empty String.
        let mut builder = Utf16StringBuilder::with_capacity(8);

        // 4. Let hasIndices be ToBoolean(? Get(R, "hasIndices")).
        // 5. If hasIndices is true, append the code unit 0x0064 (LATIN SMALL LETTER D) as the last code unit of result.
        // 6. Let global be ToBoolean(? Get(R, "global")).
        // 7. If global is true, append the code unit 0x0067 (LATIN SMALL LETTER G) as the last code unit of result.
        // 8. Let ignoreCase be ToBoolean(? Get(R, "ignoreCase")).
        // 9. If ignoreCase is true, append the code unit 0x0069 (LATIN SMALL LETTER I) as the last code unit of result.
        // 10. Let multiline be ToBoolean(? Get(R, "multiline")).
        // 11. If multiline is true, append the code unit 0x006D (LATIN SMALL LETTER M) as the last code unit of result.
        // 12. Let dotAll be ToBoolean(? Get(R, "dotAll")).
        // 13. If dotAll is true, append the code unit 0x0073 (LATIN SMALL LETTER S) as the last code unit of result.
        // 14. Let unicode be ToBoolean(? Get(R, "unicode")).
        // 15. If unicode is true, append the code unit 0x0075 (LATIN SMALL LETTER U) as the last code unit of result.
        // 16. Let unicodeSets be ! ToBoolean(? Get(R, "unicodeSets")).
        // 17. If unicodeSets is true, append the code unit 0x0076 (LATIN SMALL LETTER V) as the last code unit of result.
        // 18. Let sticky be ToBoolean(? Get(R, "sticky")).
        // 19. If sticky is true, append the code unit 0x0079 (LATIN SMALL LETTER Y) as the last code unit of result.
        Self::append_truthy_flags(vm, regexp_object, &mut builder)?;

        // 20. Return result.
        Ok(Value::from_string(PrimitiveString::create(
            vm,
            builder.to_utf16_string(),
        )))
    }

    /// RegExp.prototype[@@match](string) of `typed_regexp`, which unmodified_regexp() takes, where the steps from step 4
    /// on run no code and throw nothing: RegExpExec is RegExpBuiltinExec, and a global match finds every match in one
    /// search, and makes no result array for any of them. Otherwise what it leaves to those steps.
    #[inline(never)]
    pub(crate) fn symbol_match_fast_path(
        vm: &Vm,
        realm: Gc<Realm>,
        typed_regexp: Gc<RegExpObject>,
        string: Gc<PrimitiveString>,
    ) -> Result<Value, HandOver> {
        let typed_regexp_object: Gc<Object> = typed_regexp.upcast();
        let flag_bits = typed_regexp.flag_bits();
        if !flag_bits.has(RegExpFlags::GLOBAL) {
            if !Self::reading_last_index_is_unobservable(&typed_regexp_object) {
                return Err(HandOver::BuiltinExec(typed_regexp));
            }
            let builtin_match = regexp_builtin_match_or_failure(vm, typed_regexp, string).must()?;
            return Ok(regexp_builtin_exec_result(vm, typed_regexp, string, builtin_match));
        }
        if flag_bits.has(RegExpFlags::STICKY)
            || flag_bits.has(RegExpFlags::UNICODE)
            || flag_bits.has(RegExpFlags::UNICODE_SETS)
        {
            return Err(HandOver::Steps);
        }
        let Some(compiled_regex) = get_or_compile_regex(vm, &typed_regexp) else {
            return Err(HandOver::Steps);
        };

        // NB: The last search of the loop fails, and that sets lastIndex back to 0 — the value step 6.b gives it, and the
        //     only one a caller can observe afterward. It is set once nothing can hand over anymore.
        let string_data = string.utf16_string();
        let utf16_view = Utf16View::of_string(&string_data);
        let Some(found_matches) = compiled_regex.find_all(utf16_view, 0) else {
            return Err(HandOver::Steps);
        };
        let Some(last_match) = found_matches.last() else {
            typed_regexp_object.replace_direct(vm, NEW_REGEXP_OBJECT_LAST_INDEX_OFFSET, Value::from_i32(0));
            return Ok(Value::NULL);
        };
        let last_match_start = last_match.start();
        let last_match_end = last_match.end();

        let mut matches = SubstringList::new(vm);
        for found_match in found_matches.iter() {
            matches.push(PrimitiveString::create_from_substring(
                vm,
                string,
                found_match.start(),
                found_match.length(),
            ));
        }

        if typed_regexp.legacy_features_enabled() && realm == typed_regexp.realm() {
            // NB: The failed search at the end of find_all() overwrote the captures, so search again at the last match.
            let n_capture_groups = compiled_regex.capture_count();
            if n_capture_groups > 0 && compiled_regex.exec(utf16_view, last_match_start) == MatchResult::LimitExceeded {
                return Err(HandOver::Steps);
            }
            let legacy_captures = legacy_capture_slots(&compiled_regex, n_capture_groups);
            update_legacy_regexp_static_properties(
                realm.intrinsics().regexp_constructor(vm),
                string,
                last_match_start,
                last_match_end,
                &legacy_captures,
            );
        } else if realm == typed_regexp.realm() {
            invalidate_legacy_regexp_static_properties(realm.intrinsics().regexp_constructor(vm));
        }

        typed_regexp_object.replace_direct(vm, NEW_REGEXP_OBJECT_LAST_INDEX_OFFSET, Value::from_i32(0));
        Ok(matches.into_array(vm, realm))
    }

    // 22.2.6.8 RegExp.prototype [ @@match ] ( string ), https://tc39.es/ecma262/#sec-regexp.prototype-@@match
    fn symbol_match(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");

        // 1. Let rx be the this value.
        // 2. If Type(rx) is not Object, throw a TypeError exception.
        let regexp_object = this_object(vm)?;

        // 3. Let S be ? ToString(string).
        let string = vm.argument(0).to_primitive_string(vm)?;

        if let Some(typed_regexp) = Self::unmodified_regexp(vm, realm, Value::from_object(regexp_object)) {
            match Self::symbol_match_fast_path(vm, realm, typed_regexp, string) {
                Ok(result) => return Ok(result),
                Err(hand_over) => {
                    if let Some(result) = hand_over.take_up_to_steps(vm, string)? {
                        return Ok(result);
                    }
                }
            }
        }
        Self::symbol_match_steps(vm, realm, regexp_object, string)
    }

    /// The steps of RegExp.prototype[@@match](string) from step 4 on, of rx and S.
    // NB: Inlined into the builtin, as the steps of a builtin are.
    #[inline(always)]
    pub(crate) fn symbol_match_steps(
        vm: &Vm,
        realm: Gc<Realm>,
        regexp_object: Gc<Object>,
        string: Gc<PrimitiveString>,
    ) -> ThrowCompletionOr<Value> {
        // 4. Let flags be ? ToString(? Get(rx, "flags")).
        let flags_value =
            regexp_object.get_with_cache(vm, &NAMES.flags, cache(vm, CacheSite::RegExpPrototypeSymbolMatchFlags))?;
        let flags = flags_value.to_utf16_string(vm)?;

        // 5. If flags does not contain "g", then
        if !contains_code_unit(&flags, b'g') {
            // a. Return ? RegExpExec(rx, S).
            return regexp_exec(vm, &regexp_object, string);
        }

        // 6. Else,
        // a. If flags contains "u" or flags contains "v", let fullUnicode be true. Otherwise, let fullUnicode be false.
        let full_unicode = contains_code_unit(&flags, b'u') || contains_code_unit(&flags, b'v');

        // b. Perform ? Set(rx, "lastIndex", +0𝔽, true).
        regexp_object.set_with_cache(
            vm,
            &NAMES.lastIndex,
            Value::from_i32(0),
            cache(vm, CacheSite::RegExpPrototypeSymbolMatchLastIndex),
        )?;

        // c. Let A be ! ArrayCreate(0).
        let array = Array::create(vm, realm, 0, None).must();

        // d. Let n be 0.
        let mut n: u32 = 0;

        // e. Repeat,
        loop {
            // i. Let result be ? RegExpExec(rx, S).
            let result_value = regexp_exec(vm, &regexp_object, string)?;

            // ii. If result is null, then
            if result_value.is_null() {
                // 1. If n = 0, return null.
                if n == 0 {
                    return Ok(Value::NULL);
                }

                // 2. Return A.
                return Ok(Value::from_object(array));
            }

            assert!(result_value.is_object());
            let result = result_value.as_object();

            // iii. Else,

            // 1. Let matchStr be ? ToString(? Get(result, "0")).
            let match_value = result.get(vm, &PropertyKey::from(0u32))?;
            let match_string = match_value.to_utf16_string(vm)?;
            let match_string_is_empty = Utf16View::of_string(&match_string).is_empty();

            // 2. Perform ! CreateDataPropertyOrThrow(A, ! ToString(𝔽(n)), matchStr).
            array.indexed_put(
                n,
                Value::from_string(PrimitiveString::create(vm, match_string)),
                DEFAULT_ATTRIBUTES,
            );

            // 3. If matchStr is the empty String, then
            if match_string_is_empty {
                // Steps 3a-3c are implemented by increment_last_index.
                let string_data = string.utf16_string();
                increment_last_index(vm, regexp_object, Utf16View::of_string(&string_data), full_unicode)?;
            }

            // 4. Set n to n + 1.
            n = n.wrapping_add(1);
        }
    }

    /// OPTIMIZATION: RegExpExec(R, S) of `regexp_object` for JIT code, where it runs no code and throws nothing, or
    ///               None: for a RegExp object that known_unmodified_regexp() takes, whose lastIndex is a number or a
    ///               string, where matching stays within the backtracking limit.
    pub(crate) fn exec_running_no_code(
        vm: &Vm,
        realm: Gc<Realm>,
        regexp_object: Gc<Object>,
        string: Gc<PrimitiveString>,
    ) -> Option<Value> {
        let typed_regexp = Self::known_unmodified_regexp(realm, Value::from_object(regexp_object))?;
        if !Self::reading_last_index_is_unobservable(&regexp_object) {
            return None;
        }
        let builtin_match = regexp_builtin_match_or_failure(vm, typed_regexp, string).must().ok()?;
        Some(regexp_builtin_exec_result(vm, typed_regexp, string, builtin_match))
    }

    /// RegExp.prototype[@@matchAll](string) of `typed_regexp`, which unmodified_regexp() takes, where the steps from
    /// step 4 on run no code and throw nothing: SpeciesConstructor finds %RegExp%, the flags come from the builtin
    /// getters, and Construct(%RegExp%, « R, flags ») makes the RegExp object of R's source and those flags, as
    /// RegExpCreate makes it. Otherwise what it leaves to those steps.
    #[inline(never)]
    pub(crate) fn symbol_match_all_fast_path(
        vm: &Vm,
        realm: Gc<Realm>,
        typed_regexp: Gc<RegExpObject>,
        string: Gc<PrimitiveString>,
    ) -> Result<Value, HandOver> {
        let regexp_object: Gc<Object> = typed_regexp.upcast();
        if !Self::reading_last_index_is_unobservable(&regexp_object) {
            return Err(HandOver::Steps);
        }

        // NB: The getters of the flags are the builtins, which give the flags of the object.
        let flag_bits = typed_regexp.flag_bits();
        let mut flags = Utf16StringBuilder::with_capacity(8);
        for (flag, flag_character) in REGEXP_FLAGS_WITH_CHARACTERS {
            if flag_bits.has(flag) {
                flags.append_code_unit(u16::from(flag_character));
            }
        }
        let global = flag_bits.has(RegExpFlags::GLOBAL);
        let full_unicode = flag_bits.has(RegExpFlags::UNICODE) || flag_bits.has(RegExpFlags::UNICODE_SETS);

        // NB: The source and flags of a RegExp object are a valid pattern and flags, but compiling the pattern again
        //     throws where too little native stack is left for it. The steps throw there.
        let Some(matcher) = regexp_create_of_strings(vm, typed_regexp.pattern(), flags.to_utf16_string()) else {
            return Err(HandOver::Steps);
        };
        let last_index = regexp_object
            .get_direct(NEW_REGEXP_OBJECT_LAST_INDEX_OFFSET)
            .to_length(vm)
            .must();
        let matcher: Gc<Object> = matcher.upcast();
        matcher
            .set_with_cache(
                vm,
                &NAMES.lastIndex,
                Value::from_f64(last_index as f64),
                cache(vm, CacheSite::RegExpPrototypeSymbolMatchAllSetLastIndex),
            )
            .must();
        Ok(Value::from_object(RegExpStringIterator::create(
            vm,
            realm,
            matcher,
            string,
            global,
            full_unicode,
        )))
    }

    // 22.2.6.9 RegExp.prototype [ @@matchAll ] ( string ), https://tc39.es/ecma262/#sec-regexp-prototype-matchall
    fn symbol_match_all(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");

        // 1. Let R be the this value.
        // 2. If Type(R) is not Object, throw a TypeError exception.
        let regexp_object = this_object(vm)?;

        // 3. Let S be ? ToString(string).
        let string = vm.argument(0).to_primitive_string(vm)?;

        if let Some(typed_regexp) = Self::unmodified_regexp(vm, realm, Value::from_object(regexp_object)) {
            match Self::symbol_match_all_fast_path(vm, realm, typed_regexp, string) {
                Ok(result) => return Ok(result),
                Err(hand_over) => {
                    if let Some(result) = hand_over.take_up_to_steps(vm, string)? {
                        return Ok(result);
                    }
                }
            }
        }
        Self::symbol_match_all_steps(vm, realm, regexp_object, string)
    }

    /// The steps of RegExp.prototype[@@matchAll](string) from step 4 on, of R and S.
    // NB: Inlined into the builtin, as the steps of a builtin are.
    #[inline(always)]
    pub(crate) fn symbol_match_all_steps(
        vm: &Vm,
        realm: Gc<Realm>,
        regexp_object: Gc<Object>,
        string: Gc<PrimitiveString>,
    ) -> ThrowCompletionOr<Value> {
        // 4. Let C be ? SpeciesConstructor(R, %RegExp%).
        let constructor = species_constructor(vm, &regexp_object, realm.intrinsics().regexp_constructor(vm).upcast())?;

        // 5. Let flags be ? ToString(? Get(R, "flags")).
        let flags_value = regexp_object.get_with_cache(
            vm,
            &NAMES.flags,
            cache(vm, CacheSite::RegExpPrototypeSymbolMatchAllFlags),
        )?;
        let flags = flags_value.to_utf16_string(vm)?;

        // Steps 9-12 are performed early so that flags can be moved.

        // 9. If flags contains "g", let global be true.
        // 10. Else, let global be false.
        let global = contains_code_unit(&flags, b'g');

        // 11. If flags contains "u" or flags contains "v", let fullUnicode be true.
        // 12. Else, let fullUnicode be false.
        let full_unicode = contains_code_unit(&flags, b'u') || contains_code_unit(&flags, b'v');

        // 6. Let matcher be ? Construct(C, « R, flags »).
        let matcher = construct(
            vm,
            constructor,
            &[
                Value::from_object(regexp_object),
                Value::from_string(PrimitiveString::create(vm, flags)),
            ],
            None,
        )?;

        // 7. Let lastIndex be ? ToLength(? Get(R, "lastIndex")).
        let last_index_value = regexp_object.get_with_cache(
            vm,
            &NAMES.lastIndex,
            cache(vm, CacheSite::RegExpPrototypeSymbolMatchAllGetLastIndex),
        )?;
        let last_index = last_index_value.to_length(vm)?;

        // 8. Perform ? Set(matcher, "lastIndex", lastIndex, true).
        matcher.set_with_cache(
            vm,
            &NAMES.lastIndex,
            Value::from_f64(last_index as f64),
            cache(vm, CacheSite::RegExpPrototypeSymbolMatchAllSetLastIndex),
        )?;

        // 13. Return CreateRegExpStringIterator(matcher, S, global, fullUnicode).
        Ok(Value::from_object(RegExpStringIterator::create(
            vm,
            realm,
            matcher,
            string,
            global,
            full_unicode,
        )))
    }

    // 22.2.6.11 RegExp.prototype [ @@replace ] ( string, replaceValue ), https://tc39.es/ecma262/#sec-regexp.prototype-@@replace
    fn symbol_replace(vm: &Vm) -> ThrowCompletionOr<Value> {
        let string_value = vm.argument(0);
        let replace_value = vm.argument(1);

        // 1. Let rx be the this value.
        // 2. If Type(rx) is not Object, throw a TypeError exception.
        let regexp_object = this_object(vm)?;

        // 3. Let S be ? ToString(string).
        let string = string_value.to_primitive_string(vm)?;

        Self::symbol_replace_impl(vm, regexp_object, string, replace_value)
    }

    /// The legacy static properties that the steps of @@replace with a global RegExp object have left after its last
    /// match, from `start` to `end`, where matching runs into the backtracking limit after it. BacktrackLimitExceeded
    /// where matching that match again runs into it too, before anything has changed.
    #[cold]
    #[inline(never)]
    fn legacy_match_of_global_replace(
        vm: &Vm,
        realm: Gc<Realm>,
        typed_regexp: Gc<RegExpObject>,
        compiled_regex: &EcmaScriptRegex,
        string: Gc<PrimitiveString>,
        start: usize,
        end: usize,
    ) -> Result<Option<LegacyMatch>, BacktrackLimitExceeded> {
        let constructor = realm.intrinsics().regexp_constructor(vm);
        if realm != typed_regexp.realm() {
            return Ok(None);
        }
        if !typed_regexp.legacy_features_enabled() {
            return Ok(Some(LegacyMatch::Invalidate(constructor)));
        }
        // NB: Matching after the last match has overwritten its captures, so it is matched again, as at the end of
        //     symbol_replace_fast_path().
        let n_capture_groups = compiled_regex.capture_count();
        if n_capture_groups > 0 && compiled_regex.exec(string.utf16_string_view(), start) == MatchResult::LimitExceeded
        {
            return Err(BacktrackLimitExceeded);
        }
        Ok(Some(LegacyMatch::Update {
            constructor,
            string,
            start: u32_from_usize(start),
            end: u32_from_usize(end),
            captures: legacy_capture_slots(compiled_regex, n_capture_groups),
        }))
    }

    /// The fast path of symbol_replace_impl(): str.replace(regexp, simple_string), on an unmodified RegExp whose flags,
    /// lastIndex and exec are all the intrinsic ones. Returns None when the regex cannot be compiled, in which case the
    /// generic path runs.
    fn symbol_replace_fast_path(
        vm: &Vm,
        realm: Gc<Realm>,
        typed_regexp: Gc<RegExpObject>,
        string: Gc<PrimitiveString>,
        replace_string: Utf16View<'_>,
    ) -> Result<Option<Value>, Stop> {
        let typed_regexp_object: Gc<Object> = typed_regexp.upcast();
        let flag_bits = typed_regexp.flag_bits();
        let is_global = flag_bits.has(RegExpFlags::GLOBAL);
        let is_sticky = flag_bits.has(RegExpFlags::STICKY);
        let is_unicode = flag_bits.has(RegExpFlags::UNICODE);
        let is_unicode_sets = flag_bits.has(RegExpFlags::UNICODE_SETS);
        // The flags string the algorithm derives global and fullUnicode from comes from the intrinsic
        // getter reading these very bits, which the predicate has just confirmed is what would happen.
        let full_unicode = is_unicode || is_unicode_sets;

        let Some(compiled_regex) = get_or_compile_regex(vm, &typed_regexp) else {
            return Ok(None);
        };

        let string_data = string.utf16_string();
        let utf16_view = Utf16View::of_string(&string_data);
        let length_s = utf16_view.length_in_code_units();
        let replace_len = replace_string.length_in_code_units();

        // NB: Where the result is too long for a string, the fast path declines before it has changed anything, and the
        //     steps throw the RangeError once they have matched to the end, as they make the result only after that.
        //     The matches of a global RegExp object change nothing before the end. Without the global flag, at most
        //     one match is replaced, at which a sticky RegExp object moves lastIndex, so the fast path declines before
        //     it matches where the string and the replacement together are too long.
        if !is_global && length_s.saturating_add(replace_len) > max_js_string_length() {
            return Ok(None);
        }

        let mut last_index: u64 = 0;
        if is_global || is_sticky {
            let last_index_value = typed_regexp_object.get_with_cache(
                vm,
                &NAMES.lastIndex,
                cache(vm, CacheSite::RegExpPrototypeSymbolReplaceFastGetLastIndex),
            )?;
            last_index = last_index_value.to_length(vm)?;
        }
        // NB: The steps set lastIndex of a global RegExp object to 0 here, and matching leaves it 0. That is written once
        //     the fast path can no longer stop, so that a helper of JIT code that stops has changed nothing (see
        //     `StateAtLimit` for what the steps leave at the backtracking limit).
        if is_global {
            last_index = 0;
        }

        let n_capture_groups = compiled_regex.capture_count();

        let need_legacy = typed_regexp.legacy_features_enabled() && realm == typed_regexp.realm();

        // NB: Defer allocating the output builder until a match actually changes the string, so
        //     zero-match and no-op replacements (e.g. replacing single spaces with " ") return the
        //     original string with no allocation or copy.
        let mut accumulated_result: Option<Utf16StringBuilder> = None;
        let mut accumulated_result_length: usize = 0;
        let mut next_source_position: usize = 0;
        let mut had_match = false;
        let mut last_match_start: usize = 0;
        let mut last_match_end: usize = 0;
        let single_replace_unit = (replace_len == 1).then(|| replace_string.code_unit_at(0));

        // OPTIMIZATION: For global, non-sticky patterns, use batch find_all
        // to find all matches in a single Rust call.
        let found_matches = if is_global && !is_sticky && !full_unicode {
            compiled_regex.find_all(utf16_view, last_index as usize)
        } else {
            None
        };
        if let Some(found_matches) = found_matches {
            if let Some(last_match) = found_matches.last() {
                had_match = true;
                last_match_start = last_match.start();
                last_match_end = last_match.end();

                for found_match in found_matches.iter() {
                    let match_start = found_match.start();
                    let match_end = found_match.end();
                    if match_start >= next_source_position {
                        let match_len = match_end - match_start;
                        let is_noop = if let Some(unit) = single_replace_unit {
                            match_len == 1 && utf16_view.code_unit_at(match_start) == unit
                        } else {
                            match_len == replace_len
                                && utf16_view.substring_view(match_start, match_len) == replace_string
                        };
                        if is_noop {
                            continue;
                        }
                        let substring =
                            utf16_view.substring_view(next_source_position, match_start - next_source_position);
                        let Some(result_length) = js_string_length_sum(
                            accumulated_result_length,
                            substring.length_in_code_units() + replace_len,
                        ) else {
                            return Ok(None);
                        };
                        accumulated_result_length = result_length;
                        let builder = accumulated_result
                            .get_or_insert_with(|| Utf16StringBuilder::with_capacity(length_s + replace_len));
                        builder.append(substring);
                        builder.append(replace_string);
                        next_source_position = match_end;
                    }
                }
            }
        } else {
            // Loop finding matches and building the result string.
            loop {
                if last_index > length_s as u64 {
                    if is_sticky && !is_global {
                        typed_regexp_object.set_with_cache(
                            vm,
                            &NAMES.lastIndex,
                            Value::from_i32(0),
                            cache(vm, CacheSite::RegExpPrototypeSymbolReplaceFastResetLastIndex),
                        )?;
                    }
                    break;
                }

                let exec_result =
                    exec_with_unicode_last_index(&compiled_regex, utf16_view, last_index as usize, full_unicode);
                if exec_result.result == MatchResult::LimitExceeded {
                    // NB: Only a global RegExp object matches again after a match. It has changed nothing yet, so the
                    //     fast path declines where it cannot tell what the last match left.
                    let legacy_match = if had_match {
                        let Ok(legacy_match) = Self::legacy_match_of_global_replace(
                            vm,
                            realm,
                            typed_regexp,
                            &compiled_regex,
                            string,
                            last_match_start,
                            last_match_end,
                        ) else {
                            return Ok(None);
                        };
                        legacy_match
                    } else {
                        None
                    };
                    return Err(Stop::BacktrackLimitExceeded(StateAtLimit {
                        legacy_match,
                        last_index: is_global.then(|| u32_from_usize(last_index as usize)),
                    }));
                }
                let mut matched = exec_result.result == MatchResult::Match;

                // For sticky, match must start at exactly lastIndex.
                if matched
                    && is_sticky
                    && compiled_regex.capture(0).map(|found| found.start) != Some(exec_result.effective_last_index)
                {
                    matched = false;
                }

                if !matched {
                    if is_sticky && !is_global {
                        typed_regexp_object.set_with_cache(
                            vm,
                            &NAMES.lastIndex,
                            Value::from_i32(0),
                            cache(vm, CacheSite::RegExpPrototypeSymbolReplaceFastResetLastIndex),
                        )?;
                    }
                    break;
                }

                let MatchPair {
                    start: match_start,
                    end: match_end,
                } = compiled_regex.whole_match();
                let match_length = match_end - match_start;
                had_match = true;
                last_match_start = match_start;
                last_match_end = match_end;

                // For sticky (non-global), update lastIndex on each match.
                // For global, lastIndex is always reset to 0 after the loop,
                // so skip intermediate updates.
                if is_sticky && !is_global {
                    typed_regexp_object.set_with_cache(
                        vm,
                        &NAMES.lastIndex,
                        index_value(match_end),
                        cache(vm, CacheSite::RegExpPrototypeSymbolReplaceFastSetLastIndex),
                    )?;
                }

                // Append the part of the string before this match + the replacement.
                if match_start >= next_source_position {
                    let is_noop = if let Some(unit) = single_replace_unit {
                        match_length == 1 && utf16_view.code_unit_at(match_start) == unit
                    } else {
                        match_length == replace_len
                            && utf16_view.substring_view(match_start, match_length) == replace_string
                    };
                    if !is_noop {
                        let substring =
                            utf16_view.substring_view(next_source_position, match_start - next_source_position);
                        let Some(result_length) = js_string_length_sum(
                            accumulated_result_length,
                            substring.length_in_code_units() + replace_len,
                        ) else {
                            return Ok(None);
                        };
                        accumulated_result_length = result_length;
                        let builder = accumulated_result
                            .get_or_insert_with(|| Utf16StringBuilder::with_capacity(length_s + replace_len));
                        builder.append(substring);
                        builder.append(replace_string);
                        next_source_position = match_start + match_length;
                    }
                }

                if !is_global {
                    break;
                }

                // Handle empty match advancement.
                if match_length == 0 {
                    if full_unicode {
                        last_index = advance_string_index(utf16_view, match_end as u64, true);
                    } else {
                        last_index = match_end as u64 + 1;
                    }
                } else {
                    last_index = match_end as u64;
                }
            }
        } // end else (non-batch path)
        // NB: The trailing part is counted now, before anything changes (see above).
        if js_string_length_sum(accumulated_result_length, length_s - next_source_position).is_none() {
            return Ok(None);
        }

        // Update legacy RegExp static properties once, with the last match.
        // For string replacements (no function callback), only the final
        // state matters since JS can't observe intermediate updates.
        if need_legacy && had_match {
            // For global replace, the internal buffer was overwritten by the
            // final failed search. Re-exec at the last match position to
            // populate captures. For non-global, the buffer is still valid.
            // A pattern without capture groups has no captures to populate.
            if is_global && n_capture_groups > 0 {
                // NB: Nothing has changed yet, so the fast path declines, and the steps, which match only once for
                //     this match, take over.
                let re_exec_result = compiled_regex.exec(utf16_view, last_match_start);
                if re_exec_result == MatchResult::LimitExceeded {
                    return Ok(None);
                }
            }
            let legacy_captures = legacy_capture_slots(&compiled_regex, n_capture_groups);
            update_legacy_regexp_static_properties(
                realm.intrinsics().regexp_constructor(vm),
                string,
                last_match_start,
                last_match_end,
                &legacy_captures,
            );
        } else if had_match && realm == typed_regexp.realm() {
            invalidate_legacy_regexp_static_properties(realm.intrinsics().regexp_constructor(vm));
        }
        if is_global {
            typed_regexp_object.replace_direct(vm, NEW_REGEXP_OBJECT_LAST_INDEX_OFFSET, Value::from_i32(0));
        }

        // Fast path: if no matches changed the string, return the original string.
        let Some(mut accumulated_result) = accumulated_result else {
            return Ok(Some(Value::from_string(string)));
        };

        // Append the trailing portion of the string.
        if next_source_position < length_s {
            accumulated_result.append(utf16_view.substring_view(next_source_position, length_s - next_source_position));
        }

        Ok(Some(Value::from_string(PrimitiveString::create(
            vm,
            accumulated_result.to_utf16_string(),
        ))))
    }

    /// OPTIMIZATION: Steps 7 to 12 of RegExp.prototype[@@replace] for an unmodified RegExp that is not sticky and has
    ///               no named groups: reading the flags runs no code, RegExpExec is RegExpBuiltinExec, and nothing
    ///               reads the result arrays but the steps after these, so the matches are found with the compiled
    ///               regex and kept as capture slots. lastIndex ends up as RegExpBuiltinExec would leave it, and so do
    ///               the legacy static properties, which reflect the last match. Returns nothing for other RegExps.
    fn find_replace_matches_natively(
        vm: &Vm,
        realm: Gc<Realm>,
        regexp_object: Gc<Object>,
        string: Gc<PrimitiveString>,
    ) -> ThrowCompletionOr<Option<NativeReplaceMatches>> {
        if !Self::replace_is_fast_and_non_observable(vm, realm, &regexp_object) {
            return Ok(None);
        }
        let typed_regexp = regexp_object
            .downcast::<RegExpObject>()
            .expect("the fast path only runs on RegExp objects");
        let flag_bits = typed_regexp.flag_bits();
        if flag_bits.has(RegExpFlags::STICKY) {
            return Ok(None);
        }
        let Some(compiled_regex) = get_or_compile_regex(vm, &typed_regexp) else {
            return Ok(None);
        };
        if !compiled_regex.named_groups().is_empty() {
            return Ok(None);
        }
        let global = flag_bits.has(RegExpFlags::GLOBAL);
        let full_unicode = flag_bits.has(RegExpFlags::UNICODE) || flag_bits.has(RegExpFlags::UNICODE_SETS);
        let slots_per_match = compiled_regex.total_groups() as usize * 2;

        let string_view = string.utf16_string_view();
        let length = string_view.length_in_code_units();
        let mut slots = Vec::new();
        // OPTIMIZATION: Where there are no captures, the slots are what find_all() finds in one go. It advances one code
        //               unit after an empty match, so Unicode patterns take the loop, and so does a search that exceeds
        //               the limit.
        if global
            && !full_unicode
            && slots_per_match == 2
            && let Some(matches) = compiled_regex.find_all(string_view, 0)
        {
            slots.reserve_exact(matches.len() * slots_per_match);
            slots.extend(
                matches
                    .iter()
                    .flat_map(|found| [found.start() as i32, found.end() as i32]),
            );
        } else {
            let mut last_index = 0;
            while last_index <= length {
                let exec_result = exec_with_unicode_last_index(&compiled_regex, string_view, last_index, full_unicode);
                if exec_result.result == MatchResult::LimitExceeded {
                    // NB: Only a global RegExp object matches again after a match. The steps have set its lastIndex to 0
                    //     before the first match, and to where they were to match next after each one.
                    let state = StateAtLimit {
                        legacy_match: Self::legacy_match_of_slots(
                            vm,
                            realm,
                            typed_regexp,
                            string,
                            &slots,
                            slots_per_match,
                        ),
                        last_index: global.then(|| u32_from_usize(last_index)),
                    };
                    return Err(Stop::BacktrackLimitExceeded(state).throw(vm, regexp_object));
                }
                if exec_result.result != MatchResult::Match {
                    break;
                }
                // NB: Most searches find nothing, and so need no room. One that is global usually finds more than one match.
                if slots.is_empty() {
                    slots = Vec::with_capacity(slots_per_match * if global { 8 } else { 1 });
                }
                for slot in 0..slots_per_match {
                    slots.push(capture_slot(&compiled_regex, slot));
                }
                if !global {
                    break;
                }
                let MatchPair {
                    start: match_start,
                    end: match_end,
                } = compiled_regex.whole_match();
                last_index = if match_end == match_start {
                    advance_string_index(string_view, match_end as u64, full_unicode) as usize
                } else {
                    match_end
                };
            }
        }

        // NB: A global search ends with a RegExpBuiltinExec that finds nothing, which sets lastIndex to 0, and one that
        //     is not global leaves it alone.
        if global {
            regexp_object.set_with_cache(
                vm,
                &NAMES.lastIndex,
                Value::from_i32(0),
                cache(vm, CacheSite::RegExpPrototypeSymbolReplaceLastIndex),
            )?;
        }

        if let Some(legacy_match) =
            Self::legacy_match_of_slots(vm, realm, typed_regexp, string, &slots, slots_per_match)
        {
            legacy_match.update();
        }

        Ok(Some(NativeReplaceMatches { slots, slots_per_match }))
    }

    /// The legacy static properties that the last of the matches of find_replace_matches_natively() leaves, whose
    /// capture slots are `slots`, `slots_per_match` for each match. None where there is no match, or where the RegExp
    /// object is of another realm.
    fn legacy_match_of_slots(
        vm: &Vm,
        realm: Gc<Realm>,
        typed_regexp: Gc<RegExpObject>,
        string: Gc<PrimitiveString>,
        slots: &[i32],
        slots_per_match: usize,
    ) -> Option<LegacyMatch> {
        let last_match = slots.rchunks(slots_per_match).next()?;
        if realm != typed_regexp.realm() {
            return None;
        }
        let constructor = realm.intrinsics().regexp_constructor(vm);
        if !typed_regexp.legacy_features_enabled() {
            return Some(LegacyMatch::Invalidate(constructor));
        }
        Some(LegacyMatch::Update {
            constructor,
            string,
            start: last_match[0] as u32,
            end: last_match[1] as u32,
            captures: LegacyCaptureSlots::new(slots_per_match / 2 - 1, |slot| last_match[slot]),
        })
    }

    /// RegExp.prototype[@@replace](string, replacement) of `typed_regexp`, which unmodified_regexp() takes, where it runs
    /// no code, or None: where its lastIndex is a number or a string.
    pub(crate) fn symbol_replace_running_no_code(
        vm: &Vm,
        realm: Gc<Realm>,
        typed_regexp: Gc<RegExpObject>,
        string: Gc<PrimitiveString>,
        replacement: LiteralReplacement<'_>,
    ) -> Result<Option<Value>, Stop> {
        if !Self::reading_last_index_is_unobservable(&typed_regexp.upcast()) {
            return Ok(None);
        }
        Self::symbol_replace_fast_path(vm, realm, typed_regexp, string, replacement.0)
    }

    pub fn symbol_replace_impl(
        vm: &Vm,
        regexp_object: Gc<Object>,
        string: Gc<PrimitiveString>,
        replace_value: Value,
    ) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");

        // 4. Let lengthS be the number of code unit elements in S.
        // 5. Let functionalReplace be IsCallable(replaceValue).

        // 6. If functionalReplace is false, then
        //     a. Set replaceValue to ? ToString(replaceValue).
        let replace_string = if replace_value.is_function() {
            None
        } else {
            let replace_string = replace_value.to_utf16_string(vm)?;

            // OPTIMIZATION: Fast path for str.replace(regexp, simple_string).
            // When the replacement is a string without $ substitution patterns,
            // we can do the entire replace natively without creating any JS objects.
            // NB: Coercing the replacement may run user code, which can redefine exec, install a flag accessor, or swap
            //     out the prototype, so the fast path decides whether it applies only now.
            if let Some(replacement) = LiteralReplacement::new(Utf16View::of_string(&replace_string))
                && let Some(typed_regexp) = Self::unmodified_regexp(vm, realm, Value::from_object(regexp_object))
                && let Some(result) = Self::symbol_replace_running_no_code(vm, realm, typed_regexp, string, replacement)
                    .map_err(|stop| stop.throw(vm, typed_regexp.upcast()))?
            {
                return Ok(result);
            }
            Some(replace_string)
        };

        // NB: Steps 7 to 12 run natively when they cannot be observed, see find_replace_matches_natively().
        let native_matches = Self::find_replace_matches_natively(vm, realm, regexp_object, string)?;
        let results: MarkedVec<'_, Gc<Object>> = MarkedVec::new(vm);
        if native_matches.is_none() {
            // 7. Let flags be ? ToString(? Get(rx, "flags")).
            let flags_value = regexp_object.get_with_cache(
                vm,
                &NAMES.flags,
                cache(vm, CacheSite::RegExpPrototypeSymbolReplaceFlags),
            )?;
            let flags = flags_value.to_utf16_string(vm)?;

            // 8. If flags contains "g", let global be true. Otherwise, let global be false.
            let global = contains_code_unit(&flags, b'g');

            // 9. If global is true, then
            if global {
                // a. Perform ? Set(rx, "lastIndex", +0𝔽, true).
                regexp_object.set_with_cache(
                    vm,
                    &NAMES.lastIndex,
                    Value::from_i32(0),
                    cache(vm, CacheSite::RegExpPrototypeSymbolReplaceLastIndex),
                )?;
            }

            // 10. Let results be a new empty List.
            // NB: The list is made above, since the steps after these read it.

            // 11. Let done be false.
            // 12. Repeat, while done is false,
            loop {
                // a. Let result be ? RegExpExec(rx, S).
                let result = regexp_exec(vm, &regexp_object, string)?;

                // b. If result is null, set done to true.
                if result.is_null() {
                    break;
                }

                // c. Else,

                // i. Append result to the end of results.
                results.push(result.as_object());

                // ii. If global is false, set done to true.
                if !global {
                    break;
                }

                // iii. Else,

                // 1. Let matchStr be ? ToString(? Get(result, "0")).
                let match_value = result.get(vm, &PropertyKey::from(0u32))?;
                let match_string = match_value.to_utf16_string(vm)?;

                // 2. If matchStr is the empty String, then
                if Utf16View::of_string(&match_string).is_empty() {
                    // b. If flags contains "u" or flags contains "v", let fullUnicode be true. Otherwise, let fullUnicode be false.
                    let full_unicode = contains_code_unit(&flags, b'u') || contains_code_unit(&flags, b'v');

                    // Steps 2a, 2c-2d are implemented by increment_last_index.
                    let string_data = string.utf16_string();
                    increment_last_index(vm, regexp_object, Utf16View::of_string(&string_data), full_unicode)?;
                }
            }
        }

        let result_count = native_matches.as_ref().map_or(results.len(), |native_matches| {
            native_matches.slots.len() / native_matches.slots_per_match
        });

        // OPTIMIZATION: Without results, steps 13 to 17 put together a copy of S, which S itself can stand in for.
        if result_count == 0 {
            return Ok(Value::from_string(string));
        }

        let string_data = string.utf16_string();
        let string_view = Utf16View::of_string(&string_data);

        // OPTIMIZATION: Steps 13 to 17 can read the matches and captures directly from the input when
        //               matching ran natively and the replacement is a string.
        if let Some(matches) = &native_matches
            && let Some(template) = &replace_string
        {
            let matches = matches
                .slots
                .chunks_exact(matches.slots_per_match)
                .map(|slots| TemplateMatch {
                    start: slots[0] as usize,
                    end: slots[1] as usize,
                    capture_slots: &slots[2..],
                });
            let result = replace_with_template(vm, string_view, Utf16View::of_string(template), matches)?;
            return Ok(Value::from_string(PrimitiveString::create(vm, result)));
        }

        // 13. Let accumulatedResult be the empty String.
        // NB: Most results are about as long as S.
        let mut accumulated_result = Utf16StringBuilder::with_capacity(string.length_in_utf16_code_units());

        // 14. Let nextSourcePosition be 0.
        let mut next_source_position: usize = 0;

        // 15. For each element result of results, do
        // NB: The list holds « matched » followed by captures, the start of the arguments of a functional replacement,
        //     which the steps for one append the rest of.
        let replacer_args: MarkedVec<'_, Value> = MarkedVec::new(vm);
        for result_index in 0..result_count {
            replacer_args.clear();
            let (matched, matched_length, position, mut named_captures) = if let Some(native_matches) = &native_matches
            {
                // OPTIMIZATION: Steps a to j read the result array RegExpBuiltinExec would have made for this match,
                //               which has the match at "0", its captures at "1" onwards, its position at "index" and
                //               undefined at "groups".
                let match_slots = &native_matches.slots[result_index * native_matches.slots_per_match
                    ..(result_index + 1) * native_matches.slots_per_match];
                let (start, end) = (match_slots[0] as usize, match_slots[1] as usize);
                let matched = substring(vm, string, start, end - start).as_string();
                replacer_args.push(Value::from_string(matched));
                for capture in match_slots[2..].chunks(2) {
                    replacer_args.push(if capture[0] >= 0 && capture[1] >= 0 {
                        substring(vm, string, capture[0] as usize, (capture[1] - capture[0]) as usize)
                    } else {
                        Value::UNDEFINED
                    });
                }
                (matched, end - start, start, Value::UNDEFINED)
            } else {
                let result = results.get(result_index).expect("the index is in bounds");

                // a. Let resultLength be ? LengthOfArrayLike(result).
                let result_length = length_of_array_like(vm, &result)?;

                // b. Let nCaptures be max(resultLength - 1, 0).
                let n_captures = result_length.saturating_sub(1);

                // c. Let matched be ? ToString(? Get(result, "0")).
                let matched_value = result.get(vm, &PropertyKey::from(0u32))?;
                let matched = matched_value.to_primitive_string(vm)?;
                replacer_args.push(Value::from_string(matched));

                // d. Let matchLength be the length of matched.
                let matched_length = matched.length_in_utf16_code_units();

                // e. Let position be ? ToIntegerOrInfinity(? Get(result, "index")).
                let position_value = result.get_with_cache(
                    vm,
                    &NAMES.index,
                    cache(vm, CacheSite::RegExpPrototypeSymbolReplaceIndex),
                )?;
                let position = position_value.to_integer_or_infinity(vm)?;

                // f. Set position to the result of clamping position between 0 and lengthS.
                let position = position.clamp(0.0, string.length_in_utf16_code_units() as f64) as usize;

                // g. Let captures be a new empty List.

                // h. Let n be 1.
                // i. Repeat, while n ≤ nCaptures,
                for n in 1..=n_captures {
                    // i. Let capN be ? Get(result, ! ToString(𝔽(n))).
                    let mut capture = result.get(vm, &PropertyKey::from_number(n))?;

                    // ii. If capN is not undefined, then
                    if !capture.is_undefined() {
                        // 1. Set capN to ? ToString(capN).
                        capture = Value::from_string(PrimitiveString::create(vm, capture.to_utf16_string(vm)?));
                    }

                    // iii. Append capN as the last element of captures.
                    replacer_args.push(capture);

                    // iv. NOTE: When n = 1, the preceding step puts the first element into captures (at index 0). More generally, the nth capture (the characters captured by the nth set of capturing parentheses) is at captures[n - 1].
                    // v. Set n to n + 1.
                }

                // j. Let namedCaptures be ? Get(result, "groups").
                let named_captures = result.get_with_cache(
                    vm,
                    &NAMES.groups,
                    cache(vm, CacheSite::RegExpPrototypeSymbolReplaceGroups),
                )?;

                (matched, matched_length, position, named_captures)
            };

            // NB: Append the text for step m as part of steps k and l to account for the entire result
            //     without building a separate replacement string. An overlapping match still runs user code.
            let prefix = (position >= next_source_position)
                .then(|| string_view.substring_view(next_source_position, position - next_source_position));

            // k. If functionalReplace is true, then
            if replace_value.is_function() {
                // i. Let replacerArgs be the list-concatenation of « matched », captures, and « 𝔽(position), S ».
                // NB: Every index in a string fits in an i32.
                const { assert!(MAX_STRING_LENGTH <= i32::MAX as usize) };
                replacer_args.extend_from_slice(&[Value::from_i32(position as i32), Value::from_string(string)]);

                // ii. If namedCaptures is not undefined, then
                if !named_captures.is_undefined() {
                    // 1. Append namedCaptures as the last element of replacerArgs.
                    replacer_args.push(named_captures);
                }

                // iii. Let replValue be ? Call(replaceValue, undefined, replacerArgs).
                let replace_result = call_function_object(
                    vm,
                    replace_value.as_function(),
                    Value::UNDEFINED,
                    &replacer_args.values(),
                )?;

                // iv. Let replacement be ? ToString(replValue).
                let replacement = replace_result.to_primitive_string(vm)?;
                if let Some(prefix) = prefix {
                    append_replacement_part(vm, &mut accumulated_result, prefix)?;
                    append_replacement_part(vm, &mut accumulated_result, replacement.utf16_string_view())?;
                }
            }
            // l. Else,
            else {
                // i. If namedCaptures is not undefined, then
                if !named_captures.is_undefined() {
                    // 1. Set namedCaptures to ? ToObject(namedCaptures).
                    named_captures = Value::from_object(named_captures.to_object(vm)?);
                }

                // ii. Let replacement be ? GetSubstitution(matched, S, position, captures, namedCaptures, replaceValue).
                let replace_string = replace_string
                    .as_ref()
                    .expect("a replacement that is not a function was converted to a string");
                let matched_data = matched.utf16_string();
                append_substitution_with_captures(
                    vm,
                    Utf16View::of_string(&matched_data),
                    string_view,
                    position,
                    &replacer_args.values()[1..],
                    named_captures,
                    Utf16View::of_string(replace_string),
                    &mut accumulated_result,
                    prefix,
                )?;
            }

            // m. If position ≥ nextSourcePosition, then
            if prefix.is_some() {
                // i. NOTE: position should not normally move backwards. If it does, it is an indication of an ill-behaving RegExp subclass or use of an access triggered side-effect to change the global flag or other characteristics of rx. In such cases, the corresponding substitution is ignored.

                // ii. Set accumulatedResult to the string-concatenation of accumulatedResult, the substring of S from nextSourcePosition to position, and replacement.
                // OPTIMIZATION: Done above as each part becomes available.

                // iii. Set nextSourcePosition to position + matchLength.
                next_source_position = position + matched_length;
            }
        }

        // 16. If nextSourcePosition ≥ lengthS, return accumulatedResult.
        if next_source_position >= string.length_in_utf16_code_units() {
            return Ok(Value::from_string(PrimitiveString::create(
                vm,
                accumulated_result.to_utf16_string(),
            )));
        }

        // 17. Return the string-concatenation of accumulatedResult and the substring of S from nextSourcePosition.
        let substring = string_view.substring_view(
            next_source_position,
            string_view.length_in_code_units() - next_source_position,
        );
        append_replacement_part(vm, &mut accumulated_result, substring)?;

        Ok(Value::from_string(PrimitiveString::create(
            vm,
            accumulated_result.to_utf16_string(),
        )))
    }

    /// RegExp.prototype[@@search](string) of `typed_regexp`, which unmodified_regexp() takes, where the steps from step 4
    /// on run no code and throw nothing: they get and set lastIndex as data, and RegExpExec is RegExpBuiltinExec, whose
    /// match array nothing sees but its index. Otherwise what it leaves to those steps.
    #[inline(never)]
    pub(crate) fn symbol_search_fast_path(
        vm: &Vm,
        typed_regexp: Gc<RegExpObject>,
        string: Gc<PrimitiveString>,
    ) -> Result<Value, HandOver> {
        let regexp_object: Gc<Object> = typed_regexp.upcast();
        let previous_last_index = regexp_object.get_direct(NEW_REGEXP_OBJECT_LAST_INDEX_OFFSET);
        if !same_value(previous_last_index, Value::from_i32(0)) {
            regexp_object.replace_direct(vm, NEW_REGEXP_OBJECT_LAST_INDEX_OFFSET, Value::from_i32(0));
        }
        // NB: lastIndex is 0 now, which RegExpBuiltinExec reads without running code.
        let builtin_match = match regexp_builtin_match_or_failure(vm, typed_regexp, string).must() {
            Ok(builtin_match) => builtin_match,
            Err(failure) => {
                // NB: The steps set lastIndex to 0 before they throw, which they do again from the previous value.
                if !same_value(previous_last_index, Value::from_i32(0)) {
                    regexp_object.replace_direct(vm, NEW_REGEXP_OBJECT_LAST_INDEX_OFFSET, previous_last_index);
                    return Err(HandOver::Steps);
                }
                return Err(failure.into());
            }
        };
        let current_last_index = regexp_object.get_direct(NEW_REGEXP_OBJECT_LAST_INDEX_OFFSET);
        if !same_value(current_last_index, previous_last_index) {
            regexp_object.replace_direct(vm, NEW_REGEXP_OBJECT_LAST_INDEX_OFFSET, previous_last_index);
        }
        Ok(builtin_match.map_or(Value::from_i32(-1), |builtin_match| {
            index_value(builtin_match.match_index)
        }))
    }

    // 22.2.6.12 RegExp.prototype [ @@search ] ( string ), https://tc39.es/ecma262/#sec-regexp.prototype-@@search
    fn symbol_search(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");

        // 1. Let rx be the this value.
        // 2. If Type(rx) is not Object, throw a TypeError exception.
        let regexp_object = this_object(vm)?;

        // 3. Let S be ? ToString(string).
        let string = vm.argument(0).to_primitive_string(vm)?;

        if let Some(typed_regexp) = Self::unmodified_regexp(vm, realm, Value::from_object(regexp_object)) {
            match Self::symbol_search_fast_path(vm, typed_regexp, string) {
                Ok(result) => return Ok(result),
                Err(hand_over) => {
                    if let Some(result) = hand_over.take_up_to_steps(vm, string)? {
                        return Ok(result);
                    }
                }
            }
        }
        Self::symbol_search_steps(vm, realm, regexp_object, string)
    }

    /// The steps of RegExp.prototype[@@search](string) from step 4 on, of rx and S.
    // NB: Inlined into the builtin, as the steps of a builtin are.
    #[inline(always)]
    pub(crate) fn symbol_search_steps(
        vm: &Vm,
        _realm: Gc<Realm>,
        regexp_object: Gc<Object>,
        string: Gc<PrimitiveString>,
    ) -> ThrowCompletionOr<Value> {
        // 4. Let previousLastIndex be ? Get(rx, "lastIndex").
        let previous_last_index = regexp_object.get_with_cache(
            vm,
            &NAMES.lastIndex,
            cache(vm, CacheSite::RegExpPrototypeSymbolSearchGetLastIndex),
        )?;

        // 5. If SameValue(previousLastIndex, +0𝔽) is false, then
        if !same_value(previous_last_index, Value::from_i32(0)) {
            // a. Perform ? Set(rx, "lastIndex", +0𝔽, true).
            regexp_object.set_with_cache(
                vm,
                &NAMES.lastIndex,
                Value::from_i32(0),
                cache(vm, CacheSite::RegExpPrototypeSymbolSearchResetLastIndex),
            )?;
        }

        // 6. Let result be ? RegExpExec(rx, S).
        let result = regexp_exec(vm, &regexp_object, string)?;

        // 7. Let currentLastIndex be ? Get(rx, "lastIndex").
        let current_last_index = regexp_object.get_with_cache(
            vm,
            &NAMES.lastIndex,
            cache(vm, CacheSite::RegExpPrototypeSymbolSearchGetCurrentLastIndex),
        )?;

        // 8. If SameValue(currentLastIndex, previousLastIndex) is false, then
        if !same_value(current_last_index, previous_last_index) {
            // a. Perform ? Set(rx, "lastIndex", previousLastIndex, true).
            regexp_object.set_with_cache(
                vm,
                &NAMES.lastIndex,
                previous_last_index,
                cache(vm, CacheSite::RegExpPrototypeSymbolSearchRestoreLastIndex),
            )?;
        }

        // 9. If result is null, return -1𝔽.
        if result.is_null() {
            return Ok(Value::from_i32(-1));
        }

        // 10. Return ? Get(result, "index").
        result.get_with_cache(vm, &NAMES.index, cache(vm, CacheSite::RegExpPrototypeSymbolSearchIndex))
    }

    // 22.2.6.13 get RegExp.prototype.source, https://tc39.es/ecma262/#sec-get-regexp.prototype.source
    fn source(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");

        // 1. Let R be the this value.
        // 2. If Type(R) is not Object, throw a TypeError exception.
        let regexp_object = this_object(vm)?;

        // 3. If R does not have an [[OriginalSource]] internal slot, then
        let Some(typed_regexp_object) = regexp_object.downcast::<RegExpObject>() else {
            // a. If SameValue(R, %RegExp.prototype%) is true, return "(?:)".
            if same_value(
                Value::from_object(regexp_object),
                Value::from_object(realm.intrinsics().regexp_prototype(vm)),
            ) {
                return Ok(Value::from_string(PrimitiveString::create_from_fly_string(
                    vm,
                    &Utf16FlyString::from_utf8("(?:)"),
                )));
            }

            // b. Otherwise, throw a TypeError exception.
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"RegExp"]);
        };

        // 4. Assert: R has an [[OriginalFlags]] internal slot.
        // 5. Let src be R.[[OriginalSource]].
        // 6. Let flags be R.[[OriginalFlags]].
        // 7. Return EscapeRegExpPattern(src, flags).
        let Some(source) = typed_regexp_object.escape_regexp_pattern() else {
            return vm.throw_completion(ErrorKind::RangeError, ErrorType::StringSizeMustNotOverflow, &[]);
        };
        Ok(Value::from_string(PrimitiveString::create(vm, source)))
    }

    // 22.2.6.14 RegExp.prototype [ @@split ] ( string, limit ), https://tc39.es/ecma262/#sec-regexp.prototype-@@split
    fn symbol_split(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let rx be the this value.
        // 2. If Type(rx) is not Object, throw a TypeError exception.
        let regexp_object = this_object(vm)?;

        // 3. Let S be ? ToString(string).
        let string = vm.argument(0).to_primitive_string(vm)?;

        Self::symbol_split_impl(vm, regexp_object, string, vm.argument(1))
    }

    /// The fast path of symbol_split_impl(): split with an unmodified RegExp, which bypasses the spec's
    /// SpeciesConstructor/Construct overhead and calls the regex directly with explicit start positions. Returns None
    /// when the RegExp is sticky or the regex cannot be compiled, in which case the generic path runs.
    fn symbol_split_fast_path(
        vm: &Vm,
        realm: Gc<Realm>,
        typed_regexp: Gc<RegExpObject>,
        string: Gc<PrimitiveString>,
        limit_value: Value,
    ) -> Result<Option<Value>, Stop> {
        // The compiled regex of a sticky pattern only matches at the position it is run from.
        let flag_bits = typed_regexp.flag_bits();
        if flag_bits.has(RegExpFlags::STICKY) {
            return Ok(None);
        }
        let Some(compiled_regex) = get_or_compile_regex(vm, &typed_regexp) else {
            return Ok(None);
        };

        let is_unicode = flag_bits.has(RegExpFlags::UNICODE);
        let is_unicode_sets = flag_bits.has(RegExpFlags::UNICODE_SETS);
        let unicode_matching = is_unicode || is_unicode_sets;

        let mut limit = u32::MAX;
        if !limit_value.is_undefined() {
            limit = limit_value.to_u32(vm)?;
        }

        if limit == 0 {
            return Ok(Some(SubstringList::new(vm).into_array(vm, realm)));
        }

        let string_data = string.utf16_string();
        let utf16_view = Utf16View::of_string(&string_data);
        let size = utf16_view.length_in_code_units();

        // Empty string case.
        if size == 0 {
            let empty_result = compiled_regex.exec(utf16_view, 0);
            if empty_result == MatchResult::LimitExceeded {
                return Err(Stop::BacktrackLimitExceeded(StateAtLimit::default()));
            }
            let mut substrings = SubstringList::new(vm);
            if empty_result != MatchResult::Match {
                substrings.push(string);
            }
            return Ok(Some(substrings.into_array(vm, realm)));
        }

        let mut last_match_end: usize = 0;
        let mut next_search_from: usize = 0;
        let n_capture_groups = compiled_regex.capture_count();

        let need_legacy = typed_regexp.legacy_features_enabled() && realm == typed_regexp.realm();

        // A complete split without captures can search once and reuse the regex VM across matches.
        // find_all advances one code unit after an empty match, so Unicode patterns still use the loop
        // below. Keep the scratch buffer bounded even when the separator matches at every position.
        if limit == u32::MAX
            && n_capture_groups == 0
            && !unicode_matching
            && size <= 2 * 1024 * 1024
            && let Some(matches) = compiled_regex.find_all(utf16_view, 0)
        {
            let mut substrings = SubstringList::new(vm);
            let mut last_match = None;
            for matched in matches.iter() {
                // Split never searches at the end of the string. Other empty matches still affect
                // legacy RegExp properties, even if they do not produce a field.
                if matched.start() >= size {
                    break;
                }
                last_match = Some(matched);
                if matched.end() == last_match_end {
                    continue;
                }
                substrings.push(PrimitiveString::create_from_substring(
                    vm,
                    string,
                    last_match_end,
                    matched.start() - last_match_end,
                ));
                last_match_end = matched.end();
            }
            if need_legacy && let Some(matched) = last_match {
                update_legacy_regexp_static_properties(
                    realm.intrinsics().regexp_constructor(vm),
                    string,
                    matched.start(),
                    matched.end(),
                    &legacy_capture_slots(&compiled_regex, 0),
                );
            }
            substrings.push(PrimitiveString::create_from_substring(
                vm,
                string,
                last_match_end,
                size - last_match_end,
            ));
            return Ok(Some(substrings.into_array(vm, realm)));
        }

        let array = Array::create(vm, realm, 0, None).must();
        let mut array_length: u32 = 0;

        // NB: The steps set the legacy static properties at each match. Only those of the last match can be seen, so they
        //     are set once matching can no longer stop, and left to Stop::throw() where it does (see `LegacyMatch`).
        let mut legacy_match = None;
        let finish = |legacy_match: Option<LegacyMatch>| {
            if let Some(legacy_match) = legacy_match {
                legacy_match.update();
            }
            Ok(Some(Value::from_object(array)))
        };
        while next_search_from < size {
            // The spec's split algorithm uses sticky semantics: match must
            // start at exactly next_search_from. We do a forward search and
            // then handle the case where the match starts later.
            let split_exec_result = compiled_regex.exec(utf16_view, next_search_from);
            if split_exec_result == MatchResult::LimitExceeded {
                return Err(Stop::BacktrackLimitExceeded(StateAtLimit {
                    legacy_match,
                    last_index: None,
                }));
            }
            let matched = split_exec_result == MatchResult::Match;

            if !matched {
                break;
            }

            let MatchPair {
                start: match_start,
                end: match_end,
            } = compiled_regex.whole_match();
            let last_index = match_end.min(size);

            // If the match starts at or past the end of string, it's not
            // a valid split point (spec's while q < size would have exited).
            if match_start >= size {
                break;
            }

            // Update legacy properties before split decides whether to
            // ignore this successful match.
            if need_legacy {
                legacy_match = Some(LegacyMatch::Update {
                    constructor: realm.intrinsics().regexp_constructor(vm),
                    string,
                    start: u32_from_usize(match_start),
                    end: u32_from_usize(match_end),
                    captures: legacy_capture_slots(&compiled_regex, n_capture_groups),
                });
            }

            // If the match doesn't start at next_search_from, skip to
            // where it does start.
            if match_start > next_search_from {
                next_search_from = match_start;
            }

            // If match is zero-width at same position as last split, advance.
            if last_index == last_match_end {
                next_search_from = advance_string_index(utf16_view, next_search_from as u64, unicode_matching) as usize;
                continue;
            }

            // Add substring before this match.
            array.indexed_append(
                substring(vm, string, last_match_end, next_search_from - last_match_end),
                DEFAULT_ATTRIBUTES,
            );
            array_length += 1;
            if array_length == limit {
                return finish(legacy_match);
            }

            last_match_end = last_index;

            // Add captures.
            for i in 1..=n_capture_groups {
                let captured_value = match compiled_regex.capture(i) {
                    Some(capture) => substring(vm, string, capture.start, capture.length()),
                    None => Value::UNDEFINED,
                };
                array.indexed_append(captured_value, DEFAULT_ATTRIBUTES);
                array_length += 1;
                if array_length == limit {
                    return finish(legacy_match);
                }
            }

            next_search_from = last_match_end;
        }

        // Add trailing substring.
        array.indexed_append(
            substring(vm, string, last_match_end, size - last_match_end),
            DEFAULT_ATTRIBUTES,
        );

        finish(legacy_match)
    }

    /// RegExp.prototype[@@split](string, limit) of `typed_regexp`, which unmodified_regexp() takes, where it runs no
    /// code, or None.
    /// OPTIMIZATION: An unmodified RegExp bypasses the spec's SpeciesConstructor/Construct overhead, and the regex is
    ///               run directly with explicit start positions.
    pub(crate) fn symbol_split_running_no_code(
        vm: &Vm,
        realm: Gc<Realm>,
        typed_regexp: Gc<RegExpObject>,
        string: Gc<PrimitiveString>,
        limit_value: Value,
    ) -> Result<Option<Value>, Stop> {
        if typed_regexp.legacy_features_enabled() && (limit_value.is_undefined() || limit_value.is_number()) {
            return Self::symbol_split_fast_path(vm, realm, typed_regexp, string, limit_value);
        }
        Ok(None)
    }

    pub fn symbol_split_impl(
        vm: &Vm,
        regexp_object: Gc<Object>,
        string: Gc<PrimitiveString>,
        limit_value: Value,
    ) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");

        if let Some(typed_regexp) = Self::unmodified_regexp(vm, realm, Value::from_object(regexp_object))
            && let Some(result) = Self::symbol_split_running_no_code(vm, realm, typed_regexp, string, limit_value)
                .map_err(|stop| stop.throw(vm, regexp_object))?
        {
            return Ok(result);
        }

        // 4. Let C be ? SpeciesConstructor(rx, %RegExp%).
        let constructor = species_constructor(vm, &regexp_object, realm.intrinsics().regexp_constructor(vm).upcast())?;

        // 5. Let flags be ? ToString(? Get(rx, "flags")).
        let flags_value =
            regexp_object.get_with_cache(vm, &NAMES.flags, cache(vm, CacheSite::RegExpPrototypeSymbolSplitFlags))?;
        let flags = flags_value.to_utf16_string(vm)?;

        // 6. If flags contains "u" or flags contains "v", let unicodeMatching be true.
        // 7. Else, let unicodeMatching be false.
        let unicode_matching = contains_code_unit(&flags, b'u') || contains_code_unit(&flags, b'v');

        // 8. If flags contains "y", let newFlags be flags.
        // 9. Else, let newFlags be the string-concatenation of flags and "y".
        let new_flags = if contains_code_unit(&flags, b'y') {
            flags
        } else {
            concatenate(&[Utf16View::of_string(&flags), Utf16View::Ascii(b"y")])
        };

        // 10. Let splitter be ? Construct(C, « rx, newFlags »).
        let splitter = construct(
            vm,
            constructor,
            &[
                Value::from_object(regexp_object),
                Value::from_string(PrimitiveString::create(vm, new_flags)),
            ],
            None,
        )?;

        // 11. Let A be ! ArrayCreate(0).
        let array = Array::create(vm, realm, 0, None).must();

        // 12. Let lengthA be 0.
        let mut array_length: u32 = 0;

        // 13. If limit is undefined, let lim be 2^32 - 1; else let lim be ℝ(? ToUint32(limit)).
        let mut limit = u32::MAX;
        if !limit_value.is_undefined() {
            limit = limit_value.to_u32(vm)?;
        }

        // 14. If lim is 0, return A.
        if limit == 0 {
            return Ok(Value::from_object(array));
        }

        // 15. If S is the empty String, then
        if string.is_empty() {
            // a. Let z be ? RegExpExec(splitter, S).
            let result = regexp_exec(vm, &splitter, string)?;

            // b. If z is not null, return A.
            if !result.is_null() {
                return Ok(Value::from_object(array));
            }

            // c. Perform ! CreateDataPropertyOrThrow(A, "0", S).
            array.indexed_put(0, Value::from_string(string), DEFAULT_ATTRIBUTES);

            // d. Return A.
            return Ok(Value::from_object(array));
        }

        // 16. Let size be the length of S.
        let size = string.length_in_utf16_code_units();
        let string_data = string.utf16_string();
        let string_view = Utf16View::of_string(&string_data);

        // 17. Let p be 0.
        let mut last_match_end: usize = 0;

        // 18. Let q be p.
        let mut next_search_from: usize = 0;

        // 19. Repeat, while q < size,
        while next_search_from < size {
            // a. Perform ? Set(splitter, "lastIndex", 𝔽(q), SplitBehavior::KeepEmpty).
            splitter.set_with_cache(
                vm,
                &NAMES.lastIndex,
                index_value(next_search_from),
                cache(vm, CacheSite::RegExpPrototypeSymbolSplitSetLastIndex),
            )?;

            // b. Let z be ? RegExpExec(splitter, S).
            let result = regexp_exec(vm, &splitter, string)?;

            // c. If z is null, set q to AdvanceStringIndex(S, q, unicodeMatching).
            if result.is_null() {
                next_search_from =
                    advance_string_index(string_view, next_search_from as u64, unicode_matching) as usize;
                continue;
            }

            // d. Else,

            // i. Let e be ℝ(? ToLength(? Get(splitter, "lastIndex"))).
            let last_index_value = splitter.get_with_cache(
                vm,
                &NAMES.lastIndex,
                cache(vm, CacheSite::RegExpPrototypeSymbolSplitGetLastIndex),
            )?;
            let last_index = last_index_value.to_length(vm)?;

            // ii. Set e to min(e, size).
            let last_index = last_index.min(size as u64) as usize;

            // iii. If e = p, set q to AdvanceStringIndex(S, q, unicodeMatching).
            if last_index == last_match_end {
                next_search_from =
                    advance_string_index(string_view, next_search_from as u64, unicode_matching) as usize;
                continue;
            }

            // iv. Else,

            // 1. Let T be the substring of S from p to q.
            // 2. Perform ! CreateDataPropertyOrThrow(A, ! ToString(𝔽(lengthA)), T).
            array.indexed_put(
                array_length,
                substring(vm, string, last_match_end, next_search_from - last_match_end),
                DEFAULT_ATTRIBUTES,
            );

            // 3. Set lengthA to lengthA + 1.
            array_length += 1;

            // 4. If lengthA = lim, return A.
            if array_length == limit {
                return Ok(Value::from_object(array));
            }

            // 5. Set p to e.
            last_match_end = last_index;

            // 6. Let numberOfCaptures be ? LengthOfArrayLike(z).
            let mut number_of_captures = length_of_array_like(vm, &result.as_object())?;

            // 7. Set numberOfCaptures to max(numberOfCaptures - 1, 0).
            number_of_captures = number_of_captures.saturating_sub(1);

            // 8. Let i be 1.
            // 9. Repeat, while i ≤ numberOfCaptures,
            for i in 1..=number_of_captures {
                // a. Let nextCapture be ? Get(z, ! ToString(𝔽(i))).
                let next_capture = result.get(vm, &PropertyKey::from_number(i))?;

                // b. Perform ! CreateDataPropertyOrThrow(A, ! ToString(𝔽(lengthA)), nextCapture).
                array.indexed_put(array_length, next_capture, DEFAULT_ATTRIBUTES);

                // c. Set i to i + 1.

                // d. Set lengthA to lengthA + 1.
                array_length += 1;

                // e. If lengthA = lim, return A.
                if array_length == limit {
                    return Ok(Value::from_object(array));
                }
            }

            // 10. Set q to p.
            next_search_from = last_match_end;
        }

        // 20. Let T be the substring of S from p to size.
        // 21. Perform ! CreateDataPropertyOrThrow(A, ! ToString(𝔽(lengthA)), T).
        array.indexed_put(
            array_length,
            substring(vm, string, last_match_end, size - last_match_end),
            DEFAULT_ATTRIBUTES,
        );

        // 22. Return A.
        Ok(Value::from_object(array))
    }

    // 22.2.6.16 RegExp.prototype.test ( S ), https://tc39.es/ecma262/#sec-regexp.prototype.test
    fn test(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let R be the this value.
        // 2. If Type(R) is not Object, throw a TypeError exception.
        let regexp_object = this_object(vm)?;

        // 3. Let string be ? ToString(S).
        let string = vm.argument(0).to_primitive_string(vm)?;

        if let Some(result) = Self::test_running_no_code(vm, regexp_object, string)? {
            return Ok(result);
        }

        // 4. Let match be ? RegExpExec(R, string).
        let match_ = regexp_exec(vm, &regexp_object, string)?;

        // 5. If match is not null, return true; else return false.
        Ok(Value::from_bool(!match_.is_null()))
    }

    /// Share the builtin fast path with the JIT. Decline before invoking a custom exec
    /// or coercing lastIndex, so the caller can make the ordinary call exactly once.
    pub(crate) fn test_running_no_code(
        vm: &Vm,
        regexp_object: Gc<Object>,
        string: Gc<PrimitiveString>,
    ) -> ThrowCompletionOr<Option<Value>> {
        // OPTIMIZATION: Fast path for test() on non-global, non-sticky RegExp objects.
        // Use the regex test() directly, avoiding result Array creation.
        let realm = vm.current_realm().expect("a builtin runs in a realm");
        if Self::test_is_fast_and_non_observable(vm, realm, &regexp_object) {
            let typed_regexp = regexp_object
                .downcast::<RegExpObject>()
                .expect("the fast path only runs on RegExp objects");
            let flag_bits = typed_regexp.flag_bits();
            let global = flag_bits.has(RegExpFlags::GLOBAL);
            let sticky = flag_bits.has(RegExpFlags::STICKY);

            // Only use fast path when we don't need to update lastIndex.
            if !global
                && !sticky
                && let Some(compiled_regex) = get_or_compile_regex(vm, &typed_regexp)
            {
                let utf16_view = string.utf16_string_view();

                if !typed_regexp.legacy_features_enabled() {
                    // Fastest path: just test, no captures or legacy props.
                    let test_result = compiled_regex.test(utf16_view, 0);
                    if test_result == MatchResult::LimitExceeded {
                        return throw_backtrack_limit_exceeded(vm);
                    }
                    if test_result == MatchResult::Match && realm == typed_regexp.realm() {
                        invalidate_legacy_regexp_static_properties(realm.intrinsics().regexp_constructor(vm));
                    }
                    return Ok(Some(Value::from_bool(test_result == MatchResult::Match)));
                }

                // Fast path with legacy property updates: use exec to
                // get captures, then set legacy props lazily.
                let test_exec_result = compiled_regex.exec(utf16_view, 0);
                if test_exec_result == MatchResult::LimitExceeded {
                    return throw_backtrack_limit_exceeded(vm);
                }
                let matched = test_exec_result == MatchResult::Match;
                // NB: RegExpBuiltinExec only updates the legacy static properties after a match, and only for a RegExp
                //     of the current realm.
                if matched && realm == typed_regexp.realm() {
                    let n_capture_groups = compiled_regex.capture_count();
                    let MatchPair {
                        start: match_start,
                        end: match_end,
                    } = compiled_regex.whole_match();
                    let legacy_captures = legacy_capture_slots(&compiled_regex, n_capture_groups);
                    update_legacy_regexp_static_properties(
                        realm.intrinsics().regexp_constructor(vm),
                        string,
                        match_start,
                        match_end,
                        &legacy_captures,
                    );
                }
                return Ok(Some(Value::from_bool(matched)));
            }

            // OPTIMIZATION: RegExpExec(R, string) is RegExpBuiltinExec here, whose match array nothing sees.
            return Ok(Some(Value::from_bool(
                regexp_builtin_match(vm, typed_regexp, string)?.is_some(),
            )));
        }

        Ok(None)
    }

    // 22.2.6.17 RegExp.prototype.toString ( ), https://tc39.es/ecma262/#sec-regexp.prototype.tostring
    fn to_string(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let R be the this value.
        // 2. If Type(R) is not Object, throw a TypeError exception.
        let regexp_object = this_object(vm)?;

        // 3. Let pattern be ? ToString(? Get(R, "source")).
        let source_attribute =
            regexp_object.get_with_cache(vm, &NAMES.source, cache(vm, CacheSite::RegExpPrototypeToStringSource))?;
        let pattern = source_attribute.to_primitive_string(vm)?;

        // 4. Let flags be ? ToString(? Get(R, "flags")).
        let flags_attribute =
            regexp_object.get_with_cache(vm, &NAMES.flags, cache(vm, CacheSite::RegExpPrototypeToStringFlags))?;
        let flags = flags_attribute.to_primitive_string(vm)?;

        // 5. Let result be the string-concatenation of "/", pattern, "/", and flags.
        checked_js_string_length_sum(
            vm,
            pattern.length_in_utf16_code_units() + 2,
            flags.length_in_utf16_code_units(),
            ErrorType::StringSizeMustNotOverflow,
        )?;
        // 6. Return result.
        Ok(Value::from_string(PrimitiveString::create(
            vm,
            concatenate(&[
                Utf16View::Ascii(b"/"),
                pattern.utf16_string_view(),
                Utf16View::Ascii(b"/"),
                flags.utf16_string_view(),
            ]),
        )))
    }

    // B.2.4.1 RegExp.prototype.compile ( pattern, flags ), https://tc39.es/ecma262/#sec-regexp.prototype.compile
    // B.2.4.1 RegExp.prototype.compile ( pattern, flags ), https://github.com/tc39/proposal-regexp-legacy-features#regexpprototypecompile--pattern-flags-
    fn compile(vm: &Vm) -> ThrowCompletionOr<Value> {
        let mut pattern = vm.argument(0);
        let mut flags = vm.argument(1);

        // 1. Let O be the this value.
        // 2. Perform ? RequireInternalSlot(O, [[RegExpMatcher]]).
        let regexp_object = typed_this_object::<RegExpObject>(vm, "RegExp")?;

        // 3. Let thisRealm be the current Realm Record.
        let this_realm = vm.current_realm();

        // 4. Let oRealm be the value of O’s [[Realm]] internal slot.
        let regexp_object_realm = Some(regexp_object.realm());

        // 5. If SameValue(thisRealm, oRealm) is false, throw a TypeError exception.
        if this_realm != regexp_object_realm {
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::RegExpCompileError,
                &[&"thisRealm and oRealm is not same value"],
            );
        }

        // 6. If the value of R’s [[LegacyFeaturesEnabled]] internal slot is false, throw a TypeError exception.
        if !regexp_object.legacy_features_enabled() {
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::RegExpCompileError,
                &[&"legacy features is not enabled"],
            );
        }

        // 7. If Type(pattern) is Object and pattern has a [[RegExpMatcher]] internal slot, then
        if pattern.is_object()
            && let Some(regexp_pattern) = pattern.as_object().downcast::<RegExpObject>()
        {
            // a. If flags is not undefined, throw a TypeError exception.
            if !flags.is_undefined() {
                return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotUndefined, &[&flags]);
            }

            // b. Let P be pattern.[[OriginalSource]].
            pattern = Value::from_string(PrimitiveString::create(vm, regexp_pattern.pattern()));

            // c. Let F be pattern.[[OriginalFlags]].
            flags = Value::from_string(PrimitiveString::create(vm, regexp_pattern.flags()));
        }
        // 8. Else,
        //     a. Let P be pattern.
        //     b. Let F be flags.

        // 9. Return ? RegExpInitialize(O, P, F).
        Ok(Value::from_object(regexp_object.regexp_initialize(vm, pattern, flags)?))
    }
}
