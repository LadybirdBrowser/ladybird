/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Qualified names, which Rust allocates, interns and frees, and C++ reads in place.
//! https://dom.spec.whatwg.org/#concept-element-qualified-name
//!
//! Names that are equal in every part share one [`QualifiedNameImpl`], so a name is told apart from another by its
//! address. The parts count the references to them, which C++'s DOM::QualifiedName takes and drops inline, and the last
//! one to go frees them through [`rust_dom_qualified_name_free`], whichever side drops it. Only the main thread makes,
//! counts and frees names.

use core::cell::UnsafeCell;
use core::mem::offset_of;
use core::ptr::NonNull;

use hashbrown::HashTable;

use super::strings::BorrowedString;
use super::strings::FlyStringField;
use super::strings::OptionalFlyStringField;
use super::strings::string_hash;
use super::strings::units_contain_ascii_uppercase;
use super::strings::units_equal_ascii;
use crate::stage::MainThread;
use ak::Utf16StringUnits;
use libwebcommon_rust::infra::character_types::is_ascii_whitespace;

super::trace::fields_without_cells!(QualifiedNameField);

crate::stage::main_thread_ffi_entries!(without_host);

/// The interned parts of a qualified name, which C++ reads as DOM::QualifiedName::Impl. Rust makes, interns and frees
/// them, and C++ only counts the references to them, and fills in the uppercased name as it first asks for it.
///
/// NB: QualifiedName.cpp asserts the same layout.
#[repr(C)]
pub struct QualifiedNameImpl {
    reference_count: UnsafeCell<u32>,
    /// The index of the bit of the subtree name filters for the local name, as DOM::Element's name_filter_bit() works
    /// it out.
    local_name_filter_bit_index: u8,
    _padding: u8,
    /// The LOCAL_NAME_* facts of the name, which the steps that act on an attribute by its name read.
    local_name_facts: u16,
    local_name: FlyStringField,
    lowercased_local_name: FlyStringField,
    prefix: OptionalFlyStringField,
    namespace: OptionalFlyStringField,
    as_string: FlyStringField,
    ascii_uppercased_as_string: OptionalFlyStringField,
}

const _: () = assert!(size_of::<QualifiedNameImpl>() == 56 && align_of::<QualifiedNameImpl>() == 8);
const _: () = assert!(offset_of!(QualifiedNameImpl, reference_count) == 0);
const _: () = assert!(offset_of!(QualifiedNameImpl, local_name_filter_bit_index) == 4);
const _: () = assert!(offset_of!(QualifiedNameImpl, local_name_facts) == 6);
const _: () = assert!(offset_of!(QualifiedNameImpl, local_name) == 8);
const _: () = assert!(offset_of!(QualifiedNameImpl, lowercased_local_name) == 16);
const _: () = assert!(offset_of!(QualifiedNameImpl, prefix) == 24);
const _: () = assert!(offset_of!(QualifiedNameImpl, namespace) == 32);
const _: () = assert!(offset_of!(QualifiedNameImpl, as_string) == 40);
const _: () = assert!(offset_of!(QualifiedNameImpl, ascii_uppercased_as_string) == 48);

/// The attribute types of the collections whose filters read an attribute without a namespace, as a mask of the bits
/// of the HTMLCollection::AttributeInvalidationType values but None, less one.
pub(super) const LOCAL_NAME_COLLECTION_ATTRIBUTE_TYPES: u16 = 0b1_1111;
/// The name is that of the slot attribute, or of the name attribute, without a namespace.
pub(super) const LOCAL_NAME_IS_SLOT: u16 = 1 << 5;
pub(super) const LOCAL_NAME_IS_NAME: u16 = 1 << 6;
/// The name is that of the id attribute, or of the class attribute, without a namespace.
pub(super) const LOCAL_NAME_IS_ID: u16 = 1 << 7;
pub(super) const LOCAL_NAME_IS_CLASS: u16 = 1 << 8;
/// The name is that of the checked or the value attribute, without a namespace.
pub(super) const LOCAL_NAME_IS_CHECKED_OR_VALUE: u16 = 1 << 9;
/// The attribute change steps of every element act on each change to an attribute with the name, which has no
/// namespace.
pub(super) const LOCAL_NAME_HAS_BASE_STEPS: u16 = 1 << 10;
/// The attribute change steps of every element act on a change to the value of an attribute with the name, which has
/// no namespace.
pub(super) const LOCAL_NAME_HAS_BASE_STEPS_FOR_NEW_VALUE: u16 = 1 << 11;
/// The attribute change steps of every HTML element act on each change to an attribute with the name, which has no
/// namespace.
pub(super) const LOCAL_NAME_HAS_HTML_ELEMENT_STEPS: u16 = 1 << 12;
/// The insertion steps of an HTML element read an attribute with the local name as the element connects: the style
/// attribute, whose declarations await their Content Security Policy check, the name attribute, which the document
/// registers, the dir attribute, which can give the element auto directionality, and the nonce and autofocus
/// attributes.
pub(super) const LOCAL_NAME_IS_READ_BY_CONNECTING_ELEMENT: u16 = 1 << 13;
/// The local name is "bdi", in any namespace, which gives an HTML element with it auto directionality.
pub(super) const LOCAL_NAME_IS_BDI: u16 = 1 << 14;

/// The LOCAL_NAME_* facts of a name whose local name is `local_name`, in a namespace where `has_namespace` says so.
fn local_name_facts_of(local_name: Utf16StringUnits<'_>, has_namespace: bool) -> u16 {
    // NB: No step acts on a name that is not ASCII.
    let Utf16StringUnits::Ascii(ascii) = local_name else {
        return 0;
    };
    let facts_in_any_namespace = match ascii {
        b"style" | b"name" | b"dir" | b"nonce" | b"autofocus" => LOCAL_NAME_IS_READ_BY_CONNECTING_ELEMENT,
        b"bdi" => LOCAL_NAME_IS_BDI,
        _ => 0,
    };
    if has_namespace {
        return facts_in_any_namespace;
    }
    let collection_and_slot_facts = match ascii {
        b"class" => (1 << 0) | LOCAL_NAME_IS_CLASS,
        b"name" => (1 << 1) | (1 << 2) | LOCAL_NAME_IS_NAME,
        b"id" => (1 << 2) | LOCAL_NAME_IS_ID,
        b"href" => 1 << 3,
        b"type" => 1 << 4,
        b"slot" => LOCAL_NAME_IS_SLOT,
        b"checked" | b"value" => LOCAL_NAME_IS_CHECKED_OR_VALUE,
        _ => 0,
    };
    let step_facts = match ascii {
        // The names DOM::Element::attribute_changed() acts on.
        b"blocking" | b"name" | b"class" | b"style" | b"dir" | b"lang" | b"part" | b"exportparts" => {
            LOCAL_NAME_HAS_BASE_STEPS
        }
        // The ARIA attributes that reflect elements, whose explicitly set attr-elements their changes reset.
        b"aria-activedescendant"
        | b"aria-controls"
        | b"aria-describedby"
        | b"aria-details"
        | b"aria-errormessage"
        | b"aria-flowto"
        | b"aria-labelledby"
        | b"aria-owns" => LOCAL_NAME_HAS_BASE_STEPS,
        // NB: The steps for an element's id do nothing where the value stays the same.
        // The names DOM::Element::run_attribute_change_steps() acts on: the spell checking state, and table spans.
        b"id" | b"spellcheck" | b"readonly" | b"disabled" | b"type" | b"contenteditable" | b"colspan" | b"rowspan"
        | b"span" => LOCAL_NAME_HAS_BASE_STEPS_FOR_NEW_VALUE,
        // https://html.spec.whatwg.org/multipage/urls-and-fetching.html#nonce-attributes
        b"nonce" => LOCAL_NAME_HAS_BASE_STEPS,
        // The names HTML::HTMLElement::attribute_changed() acts on, and its event handler content attributes.
        b"inert" | b"popover" => LOCAL_NAME_HAS_HTML_ELEMENT_STEPS,
        _ if ascii.starts_with(b"on") => LOCAL_NAME_HAS_HTML_ELEMENT_STEPS,
        _ => 0,
    };
    facts_in_any_namespace | collection_and_slot_facts | step_facts
}

impl QualifiedNameImpl {
    /// https://dom.spec.whatwg.org/#concept-attribute-local-name
    #[inline(always)]
    pub fn local_name(&self) -> &FlyStringField {
        &self.local_name
    }

    /// The bit of the subtree name filters for the local name, as DOM::Element's name_filter_bit() works it out.
    #[inline(always)]
    pub fn local_name_filter_bit(&self) -> u64 {
        1 << self.local_name_filter_bit_index
    }

    /// The LOCAL_NAME_* facts of the name.
    #[inline(always)]
    pub fn local_name_facts(&self) -> u16 {
        self.local_name_facts
    }

    /// The namespace, or none for the null namespace.
    #[inline(always)]
    pub fn namespace(&self) -> Option<&FlyStringField> {
        self.namespace.get()
    }

    /// The namespace prefix, or none for the null prefix.
    #[inline(always)]
    pub fn prefix(&self) -> Option<&FlyStringField> {
        self.prefix.get()
    }

    /// The qualified name as a string.
    #[inline(always)]
    pub fn as_string(&self) -> &FlyStringField {
        &self.as_string
    }

    /// The qualified name, ASCII uppercased, which the parts keep once it is first asked for, as
    /// DOM::QualifiedName::ascii_uppercased_as_string() does.
    pub(super) fn ascii_uppercased_as_string(&self) -> ak::Utf16FlyString {
        if let Some(uppercased) = self.ascii_uppercased_as_string.get() {
            return uppercased.to_fly_string();
        }
        let uppercased = ak::Utf16FlyString::from_utf16_string(&ascii_uppercased(self.as_string.units()));
        // SAFETY: Nothing borrows the field, which holds no string yet.
        drop(unsafe { self.ascii_uppercased_as_string.replace(Some(uppercased.clone())) });
        uppercased
    }

    /// The raw words of the local name, the prefix and the namespace, which name the parts in the table.
    #[inline(always)]
    fn key(&self) -> Key {
        Key {
            local_name: self.local_name.raw_identity(),
            prefix: self.prefix.get().map_or(0, FlyStringField::raw_identity),
            namespace: self.namespace.get().map_or(0, FlyStringField::raw_identity),
        }
    }

    /// Takes a reference to the parts.
    ///
    /// # Safety
    ///
    /// The call must be made on the main thread, which alone counts the references to qualified names.
    #[inline(always)]
    pub(super) unsafe fn add_reference(&self) {
        // SAFETY: Guaranteed by the caller.
        unsafe { *self.reference_count.get() += 1 };
    }
}

impl Drop for QualifiedNameImpl {
    fn drop(&mut self) {
        // SAFETY: The parts own a reference to each string they hold, which nothing borrows as they are freed.
        unsafe {
            drop(self.local_name.replace(ak::Utf16FlyString::default()));
            drop(self.lowercased_local_name.replace(ak::Utf16FlyString::default()));
            drop(self.prefix.replace(None));
            drop(self.namespace.replace(None));
            drop(self.as_string.replace(ak::Utf16FlyString::default()));
            drop(self.ascii_uppercased_as_string.replace(None));
        }
    }
}

/// The string with the code units `units`, ASCII uppercased.
fn ascii_uppercased(units: Utf16StringUnits<'_>) -> ak::Utf16String {
    match units {
        Utf16StringUnits::Ascii(units) => ak::Utf16String::from_ascii(&units.to_ascii_uppercase()),
        Utf16StringUnits::Latin1(units) => ak::Utf16String::from_latin1(&units.to_ascii_uppercase()),
        Utf16StringUnits::Utf16(units) => ak::Utf16String::from_utf16(
            &units
                .iter()
                .map(|&code_unit| match u8::try_from(code_unit) {
                    Ok(byte) => u16::from(byte.to_ascii_uppercase()),
                    Err(_) => code_unit,
                })
                .collect::<Vec<u16>>(),
        ),
    }
}

/// What a name is interned by: the raw words of its local name, its prefix and its namespace, 0 for a null one.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    local_name: usize,
    prefix: usize,
    namespace: usize,
}

impl Key {
    #[inline(always)]
    fn hash(self) -> u64 {
        let mixed =
            (self.local_name as u64) ^ (self.prefix as u64).rotate_left(21) ^ (self.namespace as u64).rotate_left(42);
        let mixed = mixed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        mixed ^ (mixed >> 29)
    }
}

/// The interned names, by their parts.
struct Names(HashTable<NonNull<QualifiedNameImpl>>);

impl Names {
    const fn new() -> Self {
        Self(HashTable::new())
    }

    #[inline(always)]
    fn find(&self, key: Key) -> Option<NonNull<QualifiedNameImpl>> {
        // SAFETY: The table holds live parts only, see remove().
        self.0
            .find(key.hash(), |parts| unsafe { parts.as_ref() }.key() == key)
            .copied()
    }

    fn insert(&mut self, parts: NonNull<QualifiedNameImpl>) {
        // SAFETY: The table holds live parts only, and `parts` is live.
        let hash = unsafe { parts.as_ref() }.key().hash();
        self.0.insert_unique(hash, parts, |parts| {
            // SAFETY: The table holds live parts only.
            unsafe { parts.as_ref() }.key().hash()
        });
    }

    fn remove(&mut self, parts: NonNull<QualifiedNameImpl>) {
        // SAFETY: `parts` is live until the caller frees it, after this.
        let hash = unsafe { parts.as_ref() }.key().hash();
        if let Ok(entry) = self.0.find_entry(hash, |entry| *entry == parts) {
            entry.remove();
        }
    }
}

#[cfg(not(test))]
mod names {
    use core::cell::UnsafeCell;

    use super::Names;
    use crate::stage::MainThread;

    #[repr(transparent)]
    struct InternedNames(UnsafeCell<Names>);

    // SAFETY: Only the main thread reads or writes the table, which every access proves with its token.
    unsafe impl Sync for InternedNames {}

    static NAMES: InternedNames = InternedNames(UnsafeCell::new(Names::new()));

    #[inline(always)]
    pub(super) fn with<R>(_main_thread: &mut MainThread<'_>, f: impl FnOnce(&mut Names) -> R) -> R {
        // SAFETY: Only the main thread reaches the table, see InternedNames, and nothing else borrows it across `f`,
        //         which calls into no one who could.
        f(unsafe { &mut *NAMES.0.get() })
    }
}

// NB: Unit tests run on many threads, each of which stands in for the main thread of its own DOM.
#[cfg(test)]
mod names {
    use core::cell::RefCell;

    use super::Names;
    use crate::stage::MainThread;

    std::thread_local! {
        static NAMES: RefCell<Names> = const { RefCell::new(Names::new()) };
    }

    pub(super) fn with<R>(_main_thread: &mut MainThread<'_>, f: impl FnOnce(&mut Names) -> R) -> R {
        NAMES.with_borrow_mut(f)
    }
}

/// The parts of the name whose local name, prefix and namespace are `local_name`, `prefix` and `namespace` (raw words of
/// interned strings, 0 for a null prefix or namespace), with a reference to them that passes to the caller.
///
/// # Safety
///
/// The strings must be live for the call.
pub(super) unsafe fn ensure(
    main_thread: &mut MainThread<'_>,
    local_name: usize,
    prefix: usize,
    namespace: usize,
) -> NonNull<QualifiedNameImpl> {
    let key = Key {
        local_name,
        prefix,
        namespace,
    };
    if let Some(parts) = names::with(main_thread, |names| names.find(key)) {
        // SAFETY: The table holds live parts, on the main thread.
        unsafe { parts.as_ref().add_reference() };
        return parts;
    }
    // SAFETY: Guaranteed by the caller.
    unsafe { make(main_thread, key) }
}

/// Makes and interns the parts of the name `key` names, with one reference, which passes to the caller.
///
/// # Safety
///
/// The strings `key` names must be live for the call.
#[inline(never)]
unsafe fn make(main_thread: &mut MainThread<'_>, key: Key) -> NonNull<QualifiedNameImpl> {
    // SAFETY: Guaranteed by the caller: each nonzero word is that of a live interned string.
    let borrowed = |raw: usize| unsafe { ak::Utf16FlyString::from_raw_borrowed(raw) };
    let local_name = borrowed(key.local_name);
    let lowercased_local_name = match units_contain_ascii_uppercase(local_name.as_units()) {
        false => local_name.clone(),
        true => {
            let mut units = local_name.to_utf16().into_owned();
            for unit in &mut units {
                if (u16::from(b'A')..=u16::from(b'Z')).contains(unit) {
                    *unit += u16::from(b'a' - b'A');
                }
            }
            ak::Utf16FlyString::from_utf16(&units)
        }
    };
    let prefix = (key.prefix != 0).then(|| borrowed(key.prefix));
    let namespace = (key.namespace != 0).then(|| borrowed(key.namespace));

    // https://dom.spec.whatwg.org/#concept-attribute-qualified-name
    // https://dom.spec.whatwg.org/#concept-element-qualified-name
    // NB: The spec allows this: "User agents could have this as an internal slot as an optimization."
    let as_string = match &prefix {
        None => local_name.clone(),
        Some(prefix) => {
            let mut units = prefix.to_utf16().into_owned();
            units.push(u16::from(b':'));
            units.extend_from_slice(&local_name.to_utf16());
            ak::Utf16FlyString::from_utf16(&units)
        }
    };

    // OPTIMIZATION: Each attribute that an element gets adds the bit for its local name to the subtree name filters,
    //               so the bit is worked out once, as the name is made.
    // SAFETY: The local name is live.
    let local_name_filter_bit_index = (unsafe { string_hash(local_name.raw_identity()) } % 64) as u8;
    // OPTIMIZATION: The steps that act on an attribute by its name run for every attribute an element gets, so what
    //               they need to know of the name is worked out once, as the name is made.
    let local_name_facts = local_name_facts_of(local_name.as_units(), namespace.is_some());

    let parts = Box::new(QualifiedNameImpl {
        reference_count: UnsafeCell::new(1),
        local_name_filter_bit_index,
        _padding: 0,
        local_name_facts,
        local_name: FlyStringField::from_owned(local_name),
        lowercased_local_name: FlyStringField::from_owned(lowercased_local_name),
        prefix: OptionalFlyStringField::from_owned(prefix),
        namespace: OptionalFlyStringField::from_owned(namespace),
        as_string: FlyStringField::from_owned(as_string),
        ascii_uppercased_as_string: OptionalFlyStringField::from_owned(None),
    });
    let parts = NonNull::from(Box::leak(parts));
    names::with(main_thread, |names| names.insert(parts));
    parts
}

/// Drops a reference to the parts of a name, which frees them where it is the last.
///
/// # Safety
///
/// The caller must hold the reference.
#[inline(always)]
pub(super) unsafe fn release(main_thread: &mut MainThread<'_>, parts: NonNull<QualifiedNameImpl>) {
    // SAFETY: Guaranteed by the caller, on the main thread.
    let count = unsafe { &mut *parts.as_ref().reference_count.get() };
    *count -= 1;
    if *count == 0 {
        // SAFETY: Nothing holds a reference to the parts any longer.
        unsafe { free(main_thread, parts) };
    }
}

/// Takes the parts of a name out of the table, and frees them.
///
/// # Safety
///
/// Nothing may hold a reference to the parts.
#[inline(never)]
unsafe fn free(main_thread: &mut MainThread<'_>, parts: NonNull<QualifiedNameImpl>) {
    names::with(main_thread, |names| names.remove(parts));
    // SAFETY: Guaranteed by the caller: the parts are a box that make() leaked, which no one refers to any more.
    drop(unsafe { Box::from_raw(parts.as_ptr()) });
}

/// The parts of the name whose local name, prefix and namespace are the strings whose raw words are `local_name`,
/// `prefix` and `namespace` (0 for null), with a reference of the caller's own to them, for DOM::QualifiedName.
///
/// # Safety
///
/// The strings must be live interned strings, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_qualified_name_ensure(
    local_name: usize,
    prefix: usize,
    namespace: usize,
) -> NonNull<QualifiedNameImpl> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    unsafe { ensure(&mut main_thread, local_name, prefix, namespace) }
}

/// Frees the parts of a name, for DOM::QualifiedName as it drops the last reference to them.
///
/// # Safety
///
/// No one may hold a reference to the parts, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_qualified_name_free(parts: NonNull<QualifiedNameImpl>) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    unsafe { free(&mut main_thread, parts) }
}

/// The code units of a string.
#[inline(always)]
fn code_units<'a>(units: &'a Utf16StringUnits<'a>) -> impl Iterator<Item = u16> + 'a {
    let (narrow, wide): (&[u8], &[u16]) = match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => (units, &[]),
        Utf16StringUnits::Utf16(units) => (&[], units),
    };
    narrow.iter().copied().map(u16::from).chain(wide.iter().copied())
}

/// https://dom.spec.whatwg.org/#valid-namespace-prefix
pub fn is_valid_namespace_prefix(prefix: Utf16StringUnits<'_>) -> bool {
    // A string is a valid namespace prefix if its length is at least 1 and it does not contain ASCII whitespace, U+0000
    // NULL, U+002F (/), or U+003E (>).
    let mut units = code_units(&prefix).peekable();
    units.peek().is_some() && units.all(|unit| !is_ascii_whitespace(unit) && !matches!(unit, 0x00 | 0x2F | 0x3E))
}

/// https://dom.spec.whatwg.org/#valid-attribute-local-name
pub fn is_valid_attribute_local_name(local_name: Utf16StringUnits<'_>) -> bool {
    // A string is a valid attribute local name if its length is at least 1 and it does not contain ASCII whitespace,
    // U+0000 NULL, U+002F (/), U+003D (=), or U+003E (>).
    let mut units = code_units(&local_name).peekable();
    units.peek().is_some() && units.all(|unit| !is_ascii_whitespace(unit) && !matches!(unit, 0x00 | 0x2F | 0x3D | 0x3E))
}

/// https://dom.spec.whatwg.org/#valid-element-local-name
pub fn is_valid_element_local_name(name: Utf16StringUnits<'_>) -> bool {
    // NB: The steps check code points, which the walk reads as code units: each unit of a surrogate pair, like a lone
    //     surrogate, is in the range U+0080 to U+10FFFF, inclusive, as is the code point it is part of, and none is an
    //     ASCII code point any step looks for.
    let is_ascii_alpha = |unit: u16| matches!(unit, 0x41..=0x5A | 0x61..=0x7A);
    let is_ascii_digit = |unit: u16| matches!(unit, 0x30..=0x39);
    let mut units = code_units(&name);

    // 1. If name’s length is 0, then return false.
    let Some(first) = units.next() else {
        return false;
    };

    // 2. If name’s 0th code point is an ASCII alpha, then:
    if is_ascii_alpha(first) {
        // 1. If name contains ASCII whitespace, U+0000 NULL, U+002F (/), or U+003E (>), then return false.
        // 2. Return true.
        return units.all(|unit| !is_ascii_whitespace(unit) && !matches!(unit, 0x00 | 0x2F | 0x3E));
    }

    // 3. If name’s 0th code point is not U+003A (:), U+005F (_), or in the range U+0080 to U+10FFFF, inclusive, then
    //    return false.
    if !matches!(first, 0x3A | 0x5F) && first < 0x80 {
        return false;
    }

    // 4. If name’s subsequent code points, if any, are not ASCII alphas, ASCII digits, U+002D (-), U+002E (.), U+003A
    //    (:), U+005F (_), or in the range U+0080 to U+10FFFF, inclusive, then return false.
    // 5. Return true.
    units.all(|unit| {
        is_ascii_alpha(unit) || is_ascii_digit(unit) || matches!(unit, 0x2D | 0x2E | 0x3A | 0x5F) || unit >= 0x80
    })
}

/// https://www.w3.org/TR/xml/#NT-NameStartChar
#[inline(always)]
fn is_name_start_character(code_point: u32) -> bool {
    matches!(
        code_point,
        0x3A | 0x41..=0x5A
            | 0x5F
            | 0x61..=0x7A
            | 0xC0..=0xD6
            | 0xD8..=0xF6
            | 0xF8..=0x2FF
            | 0x370..=0x37D
            | 0x37F..=0x1FFF
            | 0x200C..=0x200D
            | 0x2070..=0x218F
            | 0x2C00..=0x2FEF
            | 0x3001..=0xD7FF
            | 0xF900..=0xFDCF
            | 0xFDF0..=0xFFFD
            | 0x10000..=0xEFFFF
    )
}

/// https://www.w3.org/TR/xml/#NT-NameChar
#[inline(always)]
fn is_name_character(code_point: u32) -> bool {
    is_name_start_character(code_point)
        || matches!(code_point, 0x2D | 0x2E | 0x30..=0x39 | 0xB7 | 0x300..=0x36F | 0x203F..=0x2040)
}

/// Whether `name` matches the Name production of XML. https://www.w3.org/TR/xml/#NT-Name
pub fn is_valid_name(name: Utf16StringUnits<'_>) -> bool {
    // NB: A lone surrogate is no character, and matches no production.
    let mut code_points = char::decode_utf16(code_units(&name)).map(|code_point| code_point.map(u32::from));
    let Some(Ok(first)) = code_points.next() else {
        return false;
    };
    is_name_start_character(first) && code_points.all(|code_point| code_point.is_ok_and(is_name_character))
}

/// What validating and extracting a namespace and a qualified name answers is valid for.
/// https://dom.spec.whatwg.org/#validate-and-extract
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValidationContext {
    Attribute,
    Element,
}

// Why validating and extracting a namespace and a qualified name throws, as the error byte of an ExtractedName says.

/// An "InvalidCharacterError" DOMException: the prefix is not a valid namespace prefix.
pub const VALIDATE_AND_EXTRACT_INVALID_NAMESPACE_PREFIX: u8 = 1;
/// An "InvalidCharacterError" DOMException: the local name is not a valid attribute local name.
pub const VALIDATE_AND_EXTRACT_INVALID_ATTRIBUTE_LOCAL_NAME: u8 = 2;
/// An "InvalidCharacterError" DOMException: the local name is not a valid element local name.
pub const VALIDATE_AND_EXTRACT_INVALID_ELEMENT_LOCAL_NAME: u8 = 3;
/// A "NamespaceError" DOMException: the prefix is non-null and the namespace is null.
pub const VALIDATE_AND_EXTRACT_PREFIX_WITH_NULL_NAMESPACE: u8 = 4;
/// A "NamespaceError" DOMException: the prefix is "xml" and the namespace is not the XML namespace.
pub const VALIDATE_AND_EXTRACT_XML_PREFIX_WITH_NON_XML_NAMESPACE: u8 = 5;
/// A "NamespaceError" DOMException: the qualified name or the prefix is "xmlns" and the namespace is not the XMLNS
/// namespace.
pub const VALIDATE_AND_EXTRACT_XMLNS_PREFIX_WITH_NON_XMLNS_NAMESPACE: u8 = 6;
/// A "NamespaceError" DOMException: the namespace is the XMLNS namespace and neither the qualified name nor the prefix is
/// "xmlns".
pub const VALIDATE_AND_EXTRACT_XMLNS_NAMESPACE_WITHOUT_XMLNS_PREFIX: u8 = 7;

/// What validating and extracting a namespace and a qualified name answers: the error that it throws, one of
/// VALIDATE_AND_EXTRACT_*, or 0 and the parts of the name it extracts, with a reference to them that passes to the
/// caller.
#[repr(C)]
pub struct ExtractedName {
    pub error: u8,
    pub name: Option<NonNull<QualifiedNameImpl>>,
}

impl ExtractedName {
    const fn error(error: u8) -> Self {
        Self { error, name: None }
    }
}

/// https://infra.spec.whatwg.org/#xml-namespace
pub(super) const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";
/// https://infra.spec.whatwg.org/#xmlns-namespace
pub(super) const XMLNS_NAMESPACE: &str = "http://www.w3.org/2000/xmlns/";

/// The interned string of the code units at `range` of `units`.
fn interned_substring(units: &Utf16StringUnits<'_>, range: core::ops::Range<usize>) -> ak::Utf16FlyString {
    let code_units: Vec<u16> = code_units(units).skip(range.start).take(range.len()).collect();
    ak::Utf16FlyString::from_utf16(&code_units)
}

/// https://dom.spec.whatwg.org/#validate-and-extract
///
/// `namespace` and `qualified_name` are the raw words of interned strings, `namespace` 0 for null.
///
/// # Safety
///
/// The strings must be live for the call.
pub(super) unsafe fn validate_and_extract(
    main_thread: &mut MainThread<'_>,
    namespace: usize,
    qualified_name: usize,
    context: ValidationContext,
) -> ExtractedName {
    // SAFETY: Guaranteed by the caller.
    let (namespace_string, qualified_name_string) = unsafe {
        (
            (namespace != 0).then(|| BorrowedString::from_raw(namespace)),
            BorrowedString::from_raw(qualified_name),
        )
    };
    let qualified_name_units = || qualified_name_string.units();
    let is = |units: Utf16StringUnits<'_>, ascii: &str| units_equal_ascii(units, ascii);

    // To validate and extract a namespace and qualifiedName given a context:

    // 1. If namespace is the empty string, then set it to null.
    let namespace_string = namespace_string.filter(|namespace| !namespace.units().is_empty());
    let namespace = namespace_string.map_or(0, BorrowedString::raw);
    let namespace_is = |ascii: &str| namespace_string.is_some_and(|namespace| is(namespace.units(), ascii));

    // 2. Let prefix be null.
    let mut prefix = None;

    // 3. Let localName be qualifiedName.
    let mut local_name_range = 0..code_units(&qualified_name_units()).count();

    // 4. If qualifiedName contains a U+003A (:):
    if let Some(colon) = code_units(&qualified_name_units()).position(|unit| unit == 0x3A) {
        // 1. Set prefix to the part of qualifiedName before the first U+003A (:).
        let prefix_string = interned_substring(&qualified_name_units(), 0..colon);

        // 2. Set localName to the part of qualifiedName after the first U+003A (:).
        local_name_range = colon + 1..local_name_range.end;

        // 3. If prefix is not a valid namespace prefix, then throw an "InvalidCharacterError" DOMException.
        if !is_valid_namespace_prefix(prefix_string.as_units()) {
            return ExtractedName::error(VALIDATE_AND_EXTRACT_INVALID_NAMESPACE_PREFIX);
        }
        prefix = Some(prefix_string);
    }
    let local_name = prefix
        .as_ref()
        .map(|_| interned_substring(&qualified_name_units(), local_name_range));
    let local_name_units = || {
        local_name
            .as_ref()
            .map_or_else(qualified_name_units, ak::Utf16FlyString::as_units)
    };

    // 5. Assert: prefix is either null or a valid namespace prefix.

    // 6. If context is "attribute" and localName is not a valid attribute local name, then throw an
    //    "InvalidCharacterError" DOMException.
    if context == ValidationContext::Attribute && !is_valid_attribute_local_name(local_name_units()) {
        return ExtractedName::error(VALIDATE_AND_EXTRACT_INVALID_ATTRIBUTE_LOCAL_NAME);
    }

    // 7. If context is "element" and localName is not a valid element local name, then throw an
    //    "InvalidCharacterError" DOMException.
    if context == ValidationContext::Element && !is_valid_element_local_name(local_name_units()) {
        return ExtractedName::error(VALIDATE_AND_EXTRACT_INVALID_ELEMENT_LOCAL_NAME);
    }

    // 8. If prefix is non-null and namespace is null, then throw a "NamespaceError" DOMException.
    if prefix.is_some() && namespace == 0 {
        return ExtractedName::error(VALIDATE_AND_EXTRACT_PREFIX_WITH_NULL_NAMESPACE);
    }

    // 9. If prefix is "xml" and namespace is not the XML namespace, then throw a "NamespaceError" DOMException.
    let prefix_is = |ascii: &str| prefix.as_ref().is_some_and(|prefix| is(prefix.as_units(), ascii));
    if prefix_is("xml") && !namespace_is(XML_NAMESPACE) {
        return ExtractedName::error(VALIDATE_AND_EXTRACT_XML_PREFIX_WITH_NON_XML_NAMESPACE);
    }

    // 10. If either qualifiedName or prefix is "xmlns" and namespace is not the XMLNS namespace, then throw a
    //     "NamespaceError" DOMException.
    let qualified_name_or_prefix_is_xmlns = is(qualified_name_units(), "xmlns") || prefix_is("xmlns");
    if qualified_name_or_prefix_is_xmlns && !namespace_is(XMLNS_NAMESPACE) {
        return ExtractedName::error(VALIDATE_AND_EXTRACT_XMLNS_PREFIX_WITH_NON_XMLNS_NAMESPACE);
    }

    // 11. If namespace is the XMLNS namespace and neither qualifiedName nor prefix is "xmlns", then throw a
    //     "NamespaceError" DOMException.
    if namespace_is(XMLNS_NAMESPACE) && !qualified_name_or_prefix_is_xmlns {
        return ExtractedName::error(VALIDATE_AND_EXTRACT_XMLNS_NAMESPACE_WITHOUT_XMLNS_PREFIX);
    }

    // 12. Return (namespace, prefix, localName).
    let local_name = local_name
        .as_ref()
        .map_or(qualified_name, ak::Utf16FlyString::raw_identity);
    let prefix = prefix.as_ref().map_or(0, ak::Utf16FlyString::raw_identity);
    // SAFETY: The strings are live for the call.
    let name = unsafe { ensure(main_thread, local_name, prefix, namespace) };
    ExtractedName {
        error: 0,
        name: Some(name),
    }
}

/// Validates and extracts the namespace whose raw word is `namespace`, 0 for null, and the qualified name whose raw
/// word is `qualified_name`, given `context`, for C++, which throws the DOMException the answer names.
/// https://dom.spec.whatwg.org/#validate-and-extract
///
/// # Safety
///
/// The strings must be live interned strings, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_validate_and_extract(
    namespace: usize,
    qualified_name: usize,
    context: ValidationContext,
) -> ExtractedName {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    unsafe { validate_and_extract(&mut main_thread, namespace, qualified_name, context) }
}

/// The code units C++ passes as a view of `length` Latin-1 code units at `latin1`, where it is not null, or UTF-16 code
/// units at `utf16`.
///
/// # Safety
///
/// The code units must be live for the lifetime the caller picks.
#[inline(always)]
unsafe fn units_of_view<'a>(latin1: *const u8, utf16: *const u16, length: usize) -> Utf16StringUnits<'a> {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        match latin1.is_null() {
            false => Utf16StringUnits::Latin1(ak::slice_from_raw_parts(latin1, length)),
            true => Utf16StringUnits::Utf16(ak::slice_from_raw_parts(utf16, length)),
        }
    }
}

/// Whether the string C++ passes as a view, see units_of_view(), is a valid element local name.
/// https://dom.spec.whatwg.org/#valid-element-local-name
///
/// # Safety
///
/// The code units must be live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_is_valid_element_local_name(
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    is_valid_element_local_name(unsafe { units_of_view(latin1, utf16, length) })
}

/// Whether the string C++ passes as a view, see units_of_view(), matches the Name production of XML.
/// https://www.w3.org/TR/xml/#NT-Name
///
/// # Safety
///
/// The code units must be live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_is_valid_name(latin1: *const u8, utf16: *const u16, length: usize) -> bool {
    // SAFETY: Guaranteed by the caller.
    is_valid_name(unsafe { units_of_view(latin1, utf16, length) })
}

/// A field that holds a qualified name, laid out as C++'s DOM::QualifiedName, which is what C++ sees it as: a reference
/// to the name's interned parts, which C++ takes and drops as it constructs, assigns and destroys the field.
#[repr(transparent)]
pub struct QualifiedNameField(UnsafeCell<NonNull<QualifiedNameImpl>>);

impl QualifiedNameField {
    /// A field that names `parts`, whose reference passes to it.
    #[inline(always)]
    pub(super) fn from_owned(parts: NonNull<QualifiedNameImpl>) -> Self {
        Self(UnsafeCell::new(parts))
    }

    /// The parts the field names, whose reference passes to the caller, as the object that holds the field is
    /// destroyed.
    ///
    /// # Safety
    ///
    /// Nothing may read the field after this.
    #[inline(always)]
    pub(super) unsafe fn take(&self) -> NonNull<QualifiedNameImpl> {
        // SAFETY: Guaranteed by the caller.
        unsafe { *self.0.get() }
    }

    /// Drops the field's reference to the parts it names, as the object that holds the field is destroyed, and leaves
    /// the field null, which is what C++'s destructor of DOM::QualifiedName takes as a name that holds no reference.
    ///
    /// # Safety
    ///
    /// Nothing but that destructor may read the field after this.
    #[inline(always)]
    pub(super) unsafe fn release_leaving_null(&self, main_thread: &mut MainThread<'_>) {
        // SAFETY: Guaranteed by the caller. The field holds a reference to the parts, which passes to the release. The
        //         null that replaces it is written as a raw pointer, and never read as the field's type.
        unsafe {
            let parts = core::ptr::replace(self.0.get().cast::<*const QualifiedNameImpl>(), core::ptr::null());
            release(main_thread, NonNull::new_unchecked(parts.cast_mut()));
        }
    }

    #[inline(always)]
    pub fn parts(&self) -> &QualifiedNameImpl {
        // SAFETY: C++ does not write the field while Rust borrows it, and the parts it names live as long as it does.
        unsafe { (*self.0.get()).as_ref() }
    }

    /// https://dom.spec.whatwg.org/#concept-element-local-name
    #[inline(always)]
    pub fn local_name(&self) -> &FlyStringField {
        &self.parts().local_name
    }

    /// The local name in ASCII lowercase.
    #[inline(always)]
    pub fn lowercased_local_name(&self) -> &FlyStringField {
        &self.parts().lowercased_local_name
    }

    /// The namespace, or none for the null namespace.
    /// https://dom.spec.whatwg.org/#concept-element-namespace
    #[inline(always)]
    pub fn namespace(&self) -> Option<&FlyStringField> {
        self.parts().namespace.get()
    }

    /// The qualified name as a string: the prefix, a colon and the local name, or the local name where there is no
    /// prefix.
    /// https://dom.spec.whatwg.org/#concept-element-qualified-name
    #[inline(always)]
    pub fn as_string(&self) -> &FlyStringField {
        &self.parts().as_string
    }

    /// The word that names the name, which is the same for every field holding a name equal in every part.
    #[inline(always)]
    pub fn identity(&self) -> usize {
        // SAFETY: C++ does not write the field while Rust borrows it.
        unsafe { (*self.0.get()).as_ptr() as usize }
    }
}

#[cfg(test)]
impl QualifiedNameField {
    /// The name `local_name` in `namespace`, which the test leaks.
    pub(crate) fn for_test(local_name: &str, namespace: Option<&str>) -> Self {
        let mut main_thread = MainThread::for_test();
        let local_name = ak::Utf16FlyString::from_utf8(local_name);
        let namespace = namespace.map(ak::Utf16FlyString::from_utf8);
        // SAFETY: The strings are live for the call.
        let parts = unsafe {
            ensure(
                &mut main_thread,
                local_name.raw_identity(),
                0,
                namespace.as_ref().map_or(0, ak::Utf16FlyString::raw_identity),
            )
        };
        Self(UnsafeCell::new(parts))
    }
}

const _: () = assert!(size_of::<QualifiedNameField>() == 8 && align_of::<QualifiedNameField>() == 8);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::strings::units_equal_ascii;

    #[test]
    fn a_name_reads_its_parts_in_place() {
        let name = QualifiedNameField::for_test("svg", Some("http://www.w3.org/2000/svg"));
        assert_eq!(
            name.local_name().raw_identity(),
            FlyStringField::for_test("svg").raw_identity()
        );
        assert_eq!(
            name.namespace().map(FlyStringField::raw_identity),
            Some(FlyStringField::for_test("http://www.w3.org/2000/svg").raw_identity())
        );
        assert!(QualifiedNameField::for_test("svg", None).namespace().is_none());
    }

    #[test]
    fn names_equal_in_every_part_share_their_parts_until_the_last_reference_goes() {
        let mut main_thread = MainThread::for_test();
        let local_name = ak::Utf16FlyString::from_utf8("viewBox");
        let prefix = ak::Utf16FlyString::from_utf8("svg");
        let namespace = ak::Utf16FlyString::from_utf8("http://www.w3.org/2000/svg");
        // SAFETY: The strings are live for the calls, and each reference taken is dropped once.
        unsafe {
            let a = ensure(&mut main_thread, local_name.raw_identity(), 0, 0);
            let b = ensure(&mut main_thread, local_name.raw_identity(), 0, 0);
            assert_eq!(a, b);
            assert!(units_equal_ascii(a.as_ref().lowercased_local_name.units(), "viewbox"));
            let prefixed = ensure(
                &mut main_thread,
                local_name.raw_identity(),
                prefix.raw_identity(),
                namespace.raw_identity(),
            );
            assert_ne!(a, prefixed);
            assert!(units_equal_ascii(prefixed.as_ref().as_string().units(), "svg:viewBox"));
            release(&mut main_thread, a);
            release(&mut main_thread, b);
            release(&mut main_thread, prefixed);
            assert!(names::with(&mut main_thread, |names| names.0.is_empty()));
        }
    }
}
