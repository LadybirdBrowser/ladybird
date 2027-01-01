/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::borrow::Borrow;
use core::fmt;
use core::hash::{Hash, Hasher};
use core::num::NonZeroUsize;
use core::ops::Deref;
use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};

use crate::gc::lint_markers::HoldsNoCells;
use crate::gc::visitor::{EdgeStores, Trace, Visitor};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::value::Value;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::symbol::Symbol;
use crate::runtime::value::{DecimalDigits, integer_to_utf16_string};
use crate::utf16::{Utf16Display, Utf16StringBuilder, Utf16View, to_utf16_fly_string};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StringMayBeNumber {
    Yes,
    No,
}

/// The key of a property: one tagged word with the same bits as JS::PropertyKey. The low two bits say what it holds:
/// a fly string's raw word, which is either the address of its data or a short string, a symbol's address, or an
/// array index shifted left by two. Array-index strings are always stored as numbers, and fly strings are interned,
/// so two keys are equal exactly when their words are.
#[repr(transparent)]
pub struct PropertyKey(NonZeroUsize);

const _: () = assert!(size_of::<PropertyKey>() == size_of::<usize>());
const _: () = assert!(size_of::<Option<PropertyKey>>() == size_of::<usize>());
const _: () = assert!(size_of::<Utf16FlyString>() == size_of::<usize>());

impl PropertyKey {
    pub const NORMAL_STRING_FLAG: usize = 0;
    pub const SHORT_STRING_FLAG: usize = 1;
    pub const SYMBOL_FLAG: usize = libjs_abi::PROPERTY_KEY_SYMBOL_FLAG;
    pub const NUMBER_FLAG: usize = 3;
    const FLAG_MASK: usize = 3;

    pub fn raw_bits(&self) -> usize {
        self.0.get()
    }

    /// Strings, symbols and numeric array indices need no user code or number formatting.
    #[inline]
    pub(crate) fn from_value_without_coercion(vm: &Vm, value: Value) -> Option<Self> {
        if value.is_non_negative_int32() {
            return Some(Self::from_array_index(value.as_i32().cast_unsigned()));
        }
        if value.is_string() {
            return Some(value.as_string().property_key(vm));
        }
        if value.is_symbol() {
            return Some(Self::from_symbol(value.as_symbol()));
        }
        if value.is_double() {
            let number = value.as_f64();
            let index = number as u32;
            if index != u32::MAX && f64::from(index) == number {
                return Some(Self::from_array_index(index));
            }
        }
        None
    }

    pub fn from_value(vm: &Vm, value: Value) -> ThrowCompletionOr<PropertyKey> {
        assert!(!value.is_empty());
        if let Some(key) = Self::from_value_without_coercion(vm, value) {
            return Ok(key);
        }
        Ok(Self::from_utf16_string(&value.to_utf16_string(vm)?))
    }

    pub fn is_string(&self) -> bool {
        let flag = self.flag();
        flag == Self::NORMAL_STRING_FLAG || flag == Self::SHORT_STRING_FLAG
    }

    pub fn is_number(&self) -> bool {
        self.flag() == Self::NUMBER_FLAG
    }

    pub fn is_symbol(&self) -> bool {
        self.flag() == Self::SYMBOL_FLAG
    }

    pub fn is_private(&self) -> bool {
        self.is_symbol() && self.as_symbol().is_private()
    }

    /// Mirrors the PropertyKey constructor from an integer: indices below u32::MAX are numbers, and larger ones are
    /// strings, since they cannot be array indices.
    #[inline]
    pub fn from_number(index: u64) -> Self {
        if index < u64::from(u32::MAX) {
            Self::from_array_index(index as u32)
        } else {
            Self::from_large_index(index)
        }
    }

    fn from_large_index(index: u64) -> Self {
        Self::from_fly_string_without_number_check(Utf16FlyString::from_utf8(DecimalDigits::new(index).as_str()))
    }

    #[inline]
    fn is_short_name(raw: usize) -> bool {
        ak::has_short_ascii_storage(raw) && !ak::first_byte_of_short_ascii_storage(raw).is_ascii_digit()
    }

    /// The word of a short ASCII name is already a property key. A leading digit
    /// might instead mean an array index, which needs the ordinary conversion.
    #[inline]
    pub(crate) fn from_short_name(string: &Utf16String) -> Option<Self> {
        let raw = string.raw_identity();
        Self::is_short_name(raw).then(|| Self(NonZeroUsize::new(raw).expect("a short string has a tag")))
    }

    pub fn from_fly_string(string: Utf16FlyString, string_may_be_number: StringMayBeNumber) -> Self {
        if string_may_be_number == StringMayBeNumber::Yes
            && !Self::is_short_name(string.raw_identity())
            && let Some(property_index) = Utf16View::of_fly_string(&string).as_array_index()
        {
            return Self::from_array_index(property_index);
        }

        Self::from_fly_string_without_number_check(string)
    }

    pub fn from_utf16_string(string: &Utf16String) -> Self {
        Self::from(to_utf16_fly_string(string))
    }

    pub fn from_utf8(string: &str) -> Self {
        Self::from(Utf16FlyString::from_utf8(string))
    }

    /// Returns the string key of a string that is a constant fly string: a static string or a short string, which
    /// owns no reference. The string is a string key even if it looks like an array index.
    pub const fn from_constant_string(string: &str) -> Self {
        match ak::utf16_constant_fly_string_raw(string) {
            Some(raw) => Self(NonZeroUsize::new(raw).expect("a raw AK string is never zero")),
            None => panic!("the string is not a static string, and does not fit a short string"),
        }
    }

    pub fn from_symbol(symbol: Gc<Symbol>) -> Self {
        let address = symbol.as_ptr().expose_provenance();
        debug_assert!(address & Self::FLAG_MASK == 0);
        Self(NonZeroUsize::new(address | Self::SYMBOL_FLAG).expect("a tagged symbol address is not zero"))
    }

    fn from_array_index(index: u32) -> Self {
        Self(NonZeroUsize::new((index as usize) << 2 | Self::NUMBER_FLAG).expect("a tagged number is not zero"))
    }

    fn from_fly_string_without_number_check(string: Utf16FlyString) -> Self {
        let raw = string.into_raw();
        debug_assert!(
            raw & Self::FLAG_MASK == Self::NORMAL_STRING_FLAG || raw & Self::FLAG_MASK == Self::SHORT_STRING_FLAG
        );
        Self(NonZeroUsize::new(raw).expect("a raw AK string is never zero"))
    }

    fn flag(&self) -> usize {
        self.0.get() & Self::FLAG_MASK
    }

    pub fn as_number(&self) -> u32 {
        assert!(self.is_number());
        (self.0.get() >> 2) as u32
    }

    pub fn as_string(&self) -> &Utf16FlyString {
        assert!(self.is_string());
        // SAFETY: A string key's word is the raw word of the fly string it owns, and Utf16FlyString is a transparent
        // wrapper around that word.
        unsafe { &*core::ptr::from_ref(&self.0).cast::<Utf16FlyString>() }
    }

    pub fn as_symbol(&self) -> Gc<Symbol> {
        assert!(self.is_symbol());
        let address = self.0.get() & !Self::FLAG_MASK;
        // SAFETY: A symbol key holds the address of its symbol, which it keeps alive.
        unsafe {
            Gc::from_non_null(NonNull::new_unchecked(
                core::ptr::with_exposed_provenance_mut::<Symbol>(address),
            ))
        }
    }

    pub fn to_value(&self, vm: &Vm) -> Value {
        assert!(!self.is_private());
        if self.is_string() {
            return Value::from_string(PrimitiveString::create_from_fly_string(vm, self.as_string()));
        }
        if self.is_symbol() {
            return Value::from_symbol(self.as_symbol());
        }
        Value::from_string(PrimitiveString::create_from_unsigned_integer(
            vm,
            u64::from(self.as_number()),
        ))
    }

    pub fn to_utf16_string(&self) -> Utf16String {
        if self.is_string() {
            return Utf16String::from(self.as_string());
        }
        if self.is_symbol() {
            return self.as_symbol().descriptive_string();
        }
        integer_to_utf16_string(self.as_number().into())
    }
}

impl From<u32> for PropertyKey {
    fn from(index: u32) -> Self {
        Self::from_number(u64::from(index))
    }
}

impl From<Utf16FlyString> for PropertyKey {
    fn from(string: Utf16FlyString) -> Self {
        Self::from_fly_string(string, StringMayBeNumber::Yes)
    }
}

impl From<&Utf16String> for PropertyKey {
    fn from(string: &Utf16String) -> Self {
        Self::from_utf16_string(string)
    }
}

impl From<Gc<Symbol>> for PropertyKey {
    fn from(symbol: Gc<Symbol>) -> Self {
        Self::from_symbol(symbol)
    }
}

impl Clone for PropertyKey {
    fn clone(&self) -> Self {
        if self.is_string() {
            // SAFETY: The key owns a reference to its fly string, so the string is live; the clone owns the new one.
            unsafe { ak::reference_utf16_string(self.0.get()) };
        }
        Self(self.0)
    }
}

impl Drop for PropertyKey {
    fn drop(&mut self) {
        if self.is_string() {
            // SAFETY: The key owns one reference to its fly string, which this releases.
            drop(unsafe { Utf16FlyString::from_raw_owned(self.0.get()) });
        }
    }
}

impl PartialEq for PropertyKey {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl Eq for PropertyKey {}

impl Hash for PropertyKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

// SAFETY: A key reaches a cell only when it holds a symbol, which this visits.
unsafe impl Trace for PropertyKey {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        if self.is_symbol() {
            visitor.visit(self.as_symbol());
        }
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: A key has no interior mutability.
        unsafe { EdgeStores::assume_immutable() }
    }
}

/// A key that is a string or a number, never a symbol, so that it holds no cell and needs no rooting.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct NonSymbolPropertyKey(PropertyKey);

// SAFETY: new() takes no symbols, the only keys that hold a cell.
unsafe impl HoldsNoCells for NonSymbolPropertyKey {}

impl NonSymbolPropertyKey {
    pub fn new(key: PropertyKey) -> Option<Self> {
        (!key.is_symbol()).then_some(Self(key))
    }
}

impl Deref for NonSymbolPropertyKey {
    type Target = PropertyKey;

    fn deref(&self) -> &PropertyKey {
        &self.0
    }
}

impl Borrow<PropertyKey> for NonSymbolPropertyKey {
    fn borrow(&self) -> &PropertyKey {
        &self.0
    }
}

impl From<NonSymbolPropertyKey> for PropertyKey {
    fn from(key: NonSymbolPropertyKey) -> Self {
        key.0
    }
}

impl Utf16Display for NonSymbolPropertyKey {
    fn fmt_utf16(&self, builder: &mut Utf16StringBuilder) {
        self.0.fmt_utf16(builder);
    }
}

impl From<u32> for NonSymbolPropertyKey {
    fn from(index: u32) -> Self {
        Self(PropertyKey::from(index))
    }
}

impl From<Utf16FlyString> for NonSymbolPropertyKey {
    fn from(string: Utf16FlyString) -> Self {
        Self(PropertyKey::from(string))
    }
}

impl From<&Utf16String> for NonSymbolPropertyKey {
    fn from(string: &Utf16String) -> Self {
        Self(PropertyKey::from(string))
    }
}

/// Formats a key the way AK formats a JS::PropertyKey.
impl Utf16Display for PropertyKey {
    fn fmt_utf16(&self, builder: &mut Utf16StringBuilder) {
        if self.is_number() {
            return self.as_number().fmt_utf16(builder);
        }
        builder.append(Utf16View::of_string(&self.to_utf16_string()));
    }
}

impl fmt::Debug for PropertyKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_string() {
            return write!(
                formatter,
                "PropertyKey({:?})",
                Utf16View::of_fly_string(self.as_string()).to_utf8()
            );
        }
        if self.is_number() {
            return write!(formatter, "PropertyKey({})", self.as_number());
        }
        write!(
            formatter,
            "PropertyKey({})",
            Utf16View::of_string(&self.to_utf16_string()).to_utf8()
        )
    }
}
