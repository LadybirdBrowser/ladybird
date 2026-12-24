/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_string::CssString;
use crate::css::ffi_support::{FfiUtf16View, OwnedBox};
use crate::css::parser::syntax_parser::{RuleContext, parse_declaration_block_contents};
use crate::css::parser::value_parser::{ParseContext, RandomFunctionIndex};
use crate::css::property_metadata::{
    longhands_for_shorthand, property_id, property_is_logical_alias_including_shorthands, property_is_shorthand,
    property_logical_group, property_name, shorthand_has_leaf_longhand,
};
use crate::css::serialize::{
    required_webkit_box_alias, serialize_a_css_declaration_block, shorthand_value_of_longhands,
};
use crate::css::style::cascade::CascadeOperator;
use crate::css::style::pipeline::rule_store::{BlockCascadeData, StaticBlockCascadeData};
use crate::css::style_compute::expand_shorthands_with;
use crate::css::style_value::{RetainedStyleValueData, StyleValueData};
use crate::css::style_value_arc::StyleValueArc;
use ak::Utf16String;
use std::alloc::{Layout, alloc, dealloc, handle_alloc_error};
use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};

#[derive(Clone)]
pub struct DeclaredProperty {
    pub property_id: u16,
    pub important: bool,
    pub value: StyleValueArc,
}

impl DeclaredProperty {
    pub fn borrowed(&self) -> DeclarationRef<'_> {
        DeclarationRef {
            property_id: self.property_id,
            important: self.important,
            operator: declaration_operator(&self.value),
            value: &self.value,
        }
    }
}

/// How a declaration of `value` takes part in the cascade: as a value, or as the CSS-wide keyword
/// it is.
pub fn declaration_operator(value: &StyleValueData) -> CascadeOperator {
    use crate::css::style_compute::keyword;
    match value {
        StyleValueData::Keyword {
            keyword: keyword::INHERIT,
        } => CascadeOperator::Inherit,
        StyleValueData::Keyword {
            keyword: keyword::INITIAL,
        } => CascadeOperator::Initial,
        StyleValueData::Keyword {
            keyword: keyword::UNSET,
        } => CascadeOperator::Unset,
        StyleValueData::Keyword {
            keyword: keyword::REVERT,
        } => CascadeOperator::Revert,
        StyleValueData::Keyword {
            keyword: keyword::REVERT_LAYER,
        } => CascadeOperator::RevertLayer,
        StyleValueData::Keyword {
            keyword: keyword::REVERT_RULE,
        } => CascadeOperator::RevertRule,
        _ => CascadeOperator::Declared,
    }
}

#[derive(Clone)]
pub struct CustomProperty {
    pub name: CssString,
    pub declaration: DeclaredProperty,
}

/// A declaration's property id in bits 0-10, whether it is important in bit 11, and its cascade
/// operator in bits 12-14.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct DeclarationEntry(u16);

const _: () = assert!(size_of::<DeclarationEntry>() == 2);
const _: () = assert!(crate::css::property_metadata::LAST_LONGHAND_PROPERTY_ID < DeclarationEntry::IMPORTANT);
const _: () = assert!(crate::css::property_metadata::property_id::CUSTOM < DeclarationEntry::IMPORTANT);
const _: () = assert!((CascadeOperator::LAST as u16) < (1 << (16 - DeclarationEntry::OPERATOR_SHIFT)));

impl DeclarationEntry {
    const IMPORTANT: u16 = 1 << 11;
    const OPERATOR_SHIFT: u16 = 12;

    pub const fn from_raw_bits(bits: u16) -> Self {
        Self(bits)
    }

    pub const fn raw_bits(self) -> u16 {
        self.0
    }

    pub fn new(property_id: u16, important: bool, operator: CascadeOperator) -> Self {
        assert!(property_id < Self::IMPORTANT, "property id out of range");
        Self(property_id | if important { Self::IMPORTANT } else { 0 } | ((operator as u16) << Self::OPERATOR_SHIFT))
    }

    /// The property the declaration declares.
    #[inline]
    pub fn property(self) -> u16 {
        self.0 & (Self::IMPORTANT - 1)
    }

    pub fn important(self) -> bool {
        self.0 & Self::IMPORTANT != 0
    }

    /// How the declaration takes part in the cascade.
    #[inline]
    pub fn operator(self) -> CascadeOperator {
        CascadeOperator::from_bits((self.0 >> Self::OPERATOR_SHIFT) as u8)
    }

    #[inline]
    fn declaration(self, value: &StyleValueArc) -> DeclarationRef<'_> {
        DeclarationRef {
            property_id: self.property(),
            important: self.important(),
            operator: self.operator(),
            value,
        }
    }
}

/// A declaration of a block, borrowed from the arrays it is kept in.
#[derive(Clone, Copy)]
pub struct DeclarationRef<'a> {
    pub property_id: u16,
    pub important: bool,
    pub operator: CascadeOperator,
    pub value: &'a StyleValueArc,
}

impl DeclarationRef<'_> {
    pub fn to_declared(self) -> DeclaredProperty {
        DeclaredProperty {
            property_id: self.property_id,
            important: self.important,
            value: self.value.clone(),
        }
    }
}

pub(crate) type DeclaredPropertiesIter<'a> = std::iter::Map<
    std::iter::Zip<std::slice::Iter<'a, DeclarationEntry>, std::slice::Iter<'a, StyleValueArc>>,
    fn((&'a DeclarationEntry, &'a StyleValueArc)) -> DeclarationRef<'a>,
>;

/// The properties of a block: their values in one contiguous array, and their ids and
/// importance in another.
#[derive(Clone, Copy, Default)]
pub struct DeclaredProperties<'a> {
    values: &'a [StyleValueArc],
    entries: &'a [DeclarationEntry],
}

impl<'a> DeclaredProperties<'a> {
    #[cfg(test)]
    pub fn len(self) -> usize {
        self.values.len()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn is_empty(self) -> bool {
        self.values.is_empty()
    }

    pub fn get(self, index: usize) -> Option<DeclarationRef<'a>> {
        Some(self.entries.get(index)?.declaration(&self.values[index]))
    }

    #[inline]
    pub fn iter(self) -> DeclaredPropertiesIter<'a> {
        #[inline]
        fn declaration<'a>((entry, value): (&'a DeclarationEntry, &'a StyleValueArc)) -> DeclarationRef<'a> {
            entry.declaration(value)
        }
        self.entries.iter().zip(self.values).map(declaration)
    }
}

impl<'a> IntoIterator for DeclaredProperties<'a> {
    type Item = DeclarationRef<'a>;
    type IntoIter = DeclaredPropertiesIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a> DeclaredProperties<'a> {
    /// The entries of the properties, in their order.
    pub fn entries(self) -> &'a [DeclarationEntry] {
        self.entries
    }

    /// The values of the properties, in their order.
    pub fn values(self) -> &'a [StyleValueArc] {
        self.values
    }
}

/// A custom property of a block, borrowed from the arrays it is kept in.
#[derive(Clone, Copy)]
pub struct CustomPropertyRef<'a> {
    pub name: &'a CssString,
    pub declaration: DeclarationRef<'a>,
}

/// The custom properties of a block: their values, names and entries, each in an array of its
/// own.
#[derive(Clone, Copy, Default)]
pub struct CustomProperties<'a> {
    values: &'a [StyleValueArc],
    names: &'a [CssString],
    entries: &'a [DeclarationEntry],
}

impl<'a> CustomProperties<'a> {
    pub fn len(self) -> usize {
        self.names.len()
    }

    pub fn is_empty(self) -> bool {
        self.names.is_empty()
    }

    /// The values of the custom properties, in their order.
    pub fn values(self) -> &'a [StyleValueArc] {
        self.values
    }

    pub fn entries(self) -> &'a [DeclarationEntry] {
        self.entries
    }

    pub fn get(self, index: usize) -> Option<CustomPropertyRef<'a>> {
        Some(CustomPropertyRef {
            name: self.names.get(index)?,
            declaration: self.entries[index].declaration(&self.values[index]),
        })
    }

    #[inline]
    pub fn iter(self) -> impl ExactSizeIterator<Item = CustomPropertyRef<'a>> + Clone + 'a {
        (0..self.len()).map(move |index| CustomPropertyRef {
            name: &self.names[index],
            declaration: self.entries[index].declaration(&self.values[index]),
        })
    }
}

/// Reference count of a static declaration block that lives for the lifetime of the process.
pub const IMMORTAL_BLOCK_REFERENCES: u32 = u32::MAX;

/// The start of a declaration block's one allocation: its reference count and the lengths of its
/// arrays. The values of its properties follow it, then those of its custom properties, then the
/// names of its custom properties, then the entries of both, last so that the arrays of pointers
/// need no padding: 16 + 10 bytes per property and 18 per custom property. C++ holds a block by a
/// pointer at this header, as an opaque type.
#[repr(C)]
pub struct DeclarationBlockHeader {
    references: AtomicU32,
    /// Whether any declaration of the block can define a transition.
    declares_transitions: bool,
    /// Whether any value of the block reads an attribute.
    reads_attributes: bool,
    property_count: u32,
    custom_property_count: u32,
    /// What the style engine derives from the block, made by the first engine that publishes it,
    /// and null until then. It depends on the block's content alone.
    cascade: AtomicPtr<BlockCascadeData>,
}

const _: () = assert!(size_of::<DeclarationBlockHeader>() == 24);

/// A compile-time declaration block matching the exact layout of [`block_layout`]: `D`
/// declarations, the last `C` of which declare custom properties.
#[repr(C)]
#[allow(dead_code, reason = "the arrays are read through the header, which they follow")]
pub struct StaticDeclarationBlock<const D: usize, const C: usize> {
    header: DeclarationBlockHeader,
    values: [StyleValueArc; D],
    names: [CssString; C],
    entries: [DeclarationEntry; D],
}

impl<const D: usize, const C: usize> StaticDeclarationBlock<D, C> {
    /// A block whose cascade data holds the checks of its `P` longhands, which are the
    /// declarations that do not declare custom properties.
    pub const fn new<const P: usize>(
        declares_transitions: bool,
        reads_attributes: bool,
        cascade: &'static StaticBlockCascadeData<P>,
        values: [StyleValueArc; D],
        names: [CssString; C],
        entries: [DeclarationEntry; D],
    ) -> Self {
        assert!(D <= u32::MAX as usize && P + C == D);
        Self {
            header: DeclarationBlockHeader {
                references: AtomicU32::new(IMMORTAL_BLOCK_REFERENCES),
                declares_transitions,
                reads_attributes,
                property_count: P as u32,
                custom_property_count: C as u32,
                cascade: AtomicPtr::new(std::ptr::from_ref(&cascade.header).cast_mut()),
            },
            values,
            names,
            entries,
        }
    }
}

// SAFETY: Static declaration blocks are immutable and their refcount is IMMORTAL_BLOCK_REFERENCES.
unsafe impl<const D: usize, const C: usize> Sync for StaticDeclarationBlock<D, C> {}

/// Where the arrays of a block's allocation start.
struct BlockLayout {
    layout: Layout,
    values: usize,
    names: usize,
    entries: usize,
}

#[inline]
fn block_layout(property_count: usize, custom_property_count: usize) -> BlockLayout {
    let too_large = "declaration block too large";
    let declaration_count = property_count.checked_add(custom_property_count).expect(too_large);
    let (layout, values) = Layout::new::<DeclarationBlockHeader>()
        .extend(Layout::array::<StyleValueArc>(declaration_count).expect(too_large))
        .expect(too_large);
    let (layout, names) = layout
        .extend(Layout::array::<CssString>(custom_property_count).expect(too_large))
        .expect(too_large);
    let (layout, entries) = layout
        .extend(Layout::array::<DeclarationEntry>(declaration_count).expect(too_large))
        .expect(too_large);
    BlockLayout {
        layout,
        values,
        names,
        entries,
    }
}

impl DeclarationBlockHeader {
    #[inline]
    fn layout(&self) -> BlockLayout {
        block_layout(self.property_count as usize, self.custom_property_count as usize)
    }

    fn array<T>(&self, offset: usize, start: u32, length: u32) -> &[T] {
        // SAFETY: A header is only reached through a block, whose allocation holds the arrays
        //         after it at the offsets its layout gives.
        unsafe {
            ak::slice_from_raw_parts(
                std::ptr::from_ref(self)
                    .cast::<u8>()
                    .add(offset)
                    .cast::<T>()
                    .add(start as usize),
                length as usize,
            )
        }
    }

    #[inline]
    pub fn properties(&self) -> DeclaredProperties<'_> {
        let layout = self.layout();
        DeclaredProperties {
            values: self.array(layout.values, 0, self.property_count),
            entries: self.array(layout.entries, 0, self.property_count),
        }
    }

    pub fn custom_properties(&self) -> CustomProperties<'_> {
        let layout = self.layout();
        CustomProperties {
            values: self.array(layout.values, self.property_count, self.custom_property_count),
            names: self.array(layout.names, 0, self.custom_property_count),
            entries: self.array(layout.entries, self.property_count, self.custom_property_count),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.property_count == 0 && self.custom_property_count == 0
    }

    /// Whether the block is a [`StaticDeclarationBlock`], which is not on the heap.
    pub fn is_static(&self) -> bool {
        self.references.load(Ordering::Relaxed) == IMMORTAL_BLOCK_REFERENCES
    }

    /// What the style engine derives from the block, once an engine published it.
    #[inline]
    pub fn cascade_data(&self) -> Option<&BlockCascadeData> {
        // SAFETY: The data, once made, lives as long as the block.
        unsafe { self.cascade.load(Ordering::Acquire).as_ref() }
    }

    /// Makes what the style engine derives from the block where no engine did yet, and returns
    /// whether it did.
    pub fn make_cascade_data(&self) -> bool {
        if self.cascade_data().is_some() {
            return false;
        }
        let made = BlockCascadeData::new(self);
        match self
            .cascade
            .compare_exchange(std::ptr::null_mut(), made.as_ptr(), Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => true,
            Err(_) => {
                // SAFETY: Another engine made the block's data first, and this copy is no one's.
                unsafe { BlockCascadeData::free(made) };
                false
            }
        }
    }

    /// Ask the processor to fetch the block's arrays, reading its header.
    #[inline]
    pub fn prefetch_arrays(&self) {
        let layout = self.layout();
        let base = std::ptr::from_ref(self).cast::<u8>();
        prefetch(base.wrapping_add(layout.values));
        prefetch(base.wrapping_add(layout.entries));
        prefetch(self.cascade.load(Ordering::Relaxed).cast_const());
    }

    /// The bytes of the block's allocation and of the names of its custom properties.
    pub fn heap_bytes(&self) -> usize {
        let mut size = self.layout().layout.size();
        for property in self.custom_properties().iter() {
            size = size.saturating_add(size_of_val(property.name.units()));
        }
        size
    }

    pub(crate) fn to_builder(&self) -> DeclarationBlockBuilder {
        DeclarationBlockBuilder {
            properties: self.properties().iter().map(DeclarationRef::to_declared).collect(),
            custom_properties: CustomPropertyList::Small(
                self.custom_properties()
                    .iter()
                    .map(|property| CustomProperty {
                        name: property.name.clone(),
                        declaration: property.declaration.to_declared(),
                    })
                    .collect(),
            ),
        }
    }
}

/// An immutable declaration block shared by the parse, the CSSOM and the style engine: one counted
/// allocation holding its header and both arrays of declarations.
#[repr(transparent)]
pub struct SharedDeclarationBlock {
    header: NonNull<DeclarationBlockHeader>,
}

const _: () = assert!(size_of::<SharedDeclarationBlock>() == 8);
const _: () = assert!(size_of::<Option<SharedDeclarationBlock>>() == 8);

// SAFETY: The block is immutable while shared, its count is atomic, and its declarations are
//         Send and Sync.
unsafe impl Send for SharedDeclarationBlock {}
unsafe impl Sync for SharedDeclarationBlock {}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<DeclaredProperty>();
    assert_send_sync::<CustomProperty>();
};

/// The most references a block may have, beyond which counting aborts.
const MAXIMUM_BLOCK_REFERENCES: u32 = i32::MAX as u32;

/// Ask the processor to fetch the cache line at `address` without waiting for it.
#[inline]
pub fn prefetch<T>(address: *const T) {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: A prefetch reads nothing and cannot fault, whatever the address.
    unsafe {
        std::arch::x86_64::_mm_prefetch::<{ std::arch::x86_64::_MM_HINT_T0 }>(address.cast());
    }
    #[cfg(not(target_arch = "x86_64"))]
    let _ = address;
}

impl SharedDeclarationBlock {
    pub const fn from_static<const D: usize, const C: usize>(block: &'static StaticDeclarationBlock<D, C>) -> Self {
        Self {
            header: NonNull::from_ref(&block.header),
        }
    }

    pub fn as_ptr(&self) -> *const DeclarationBlockHeader {
        self.header.as_ptr()
    }

    pub fn ptr_eq(first: &Self, second: &Self) -> bool {
        first.header == second.header
    }

    /// Adds a reference to the block `pointer` points at.
    ///
    /// # Safety
    /// `pointer` must point at the header of a live block.
    unsafe fn increment_count(pointer: *const DeclarationBlockHeader) {
        let references = &unsafe { &*pointer }.references;
        if references.load(Ordering::Relaxed) == IMMORTAL_BLOCK_REFERENCES {
            return;
        }
        let previous = references.fetch_add(1, Ordering::Relaxed);
        if previous > MAXIMUM_BLOCK_REFERENCES {
            std::process::abort();
        }
    }

    /// Whether this is the only reference to the block.
    pub fn is_unique(&self) -> bool {
        self.references.load(Ordering::Acquire) == 1
    }

    #[cfg(test)]
    pub fn reference_count(&self) -> usize {
        self.references.load(Ordering::Relaxed) as usize
    }

    /// Whether any declaration of the block can define a transition.
    pub fn declares_transitions(&self) -> bool {
        self.declares_transitions
    }

    /// Whether any value of the block reads an attribute.
    pub fn reads_attributes(&self) -> bool {
        self.reads_attributes
    }
}

impl std::ops::Deref for SharedDeclarationBlock {
    type Target = DeclarationBlockHeader;

    fn deref(&self) -> &DeclarationBlockHeader {
        // SAFETY: The reference keeps the block alive.
        unsafe { self.header.as_ref() }
    }
}

impl Clone for SharedDeclarationBlock {
    fn clone(&self) -> Self {
        // SAFETY: This reference keeps the block alive.
        unsafe { Self::increment_count(self.as_ptr()) };
        Self { header: self.header }
    }
}

impl Drop for SharedDeclarationBlock {
    fn drop(&mut self) {
        if self.references.load(Ordering::Relaxed) == IMMORTAL_BLOCK_REFERENCES {
            return;
        }
        if self.references.fetch_sub(1, Ordering::Release) != 1 {
            return;
        }
        // NB: This load orders us after every earlier decrement, as a fence would. ThreadSanitizer does not model fences.
        let _ = self.references.load(Ordering::Acquire);
        if let Some(cascade) = NonNull::new(self.cascade.load(Ordering::Acquire)) {
            // SAFETY: The block held the data, which it frees once.
            unsafe { BlockCascadeData::free(cascade) };
        }
        let layout = self.layout();
        let base = self.header.as_ptr().cast::<u8>();
        // SAFETY: The last reference owns the declarations and the allocation `finish` made.
        unsafe {
            std::ptr::drop_in_place(std::ptr::slice_from_raw_parts_mut(
                base.add(layout.values).cast::<StyleValueArc>(),
                self.property_count as usize + self.custom_property_count as usize,
            ));
            std::ptr::drop_in_place(std::ptr::slice_from_raw_parts_mut(
                base.add(layout.names).cast::<CssString>(),
                self.custom_property_count as usize,
            ));
            dealloc(base, layout.layout);
        }
    }
}

impl Default for SharedDeclarationBlock {
    fn default() -> Self {
        DeclarationBlockBuilder::default().finish()
    }
}

impl std::fmt::Debug for SharedDeclarationBlock {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SharedDeclarationBlock")
    }
}

/// Whether `value` is a pending-substitution value naming the shorthand `declaration` declares, as
/// written there, through any shorthand nested in it.
fn value_pends_shorthand(value: &StyleValueData, declaration: &DeclaredProperty) -> bool {
    let StyleValueData::PendingSubstitution {
        original_shorthand,
        original_shorthand_value,
    } = value
    else {
        return false;
    };
    (*original_shorthand == declaration.property_id && original_shorthand_value.data() == &*declaration.value)
        || value_pends_shorthand(original_shorthand_value.data(), declaration)
}

#[derive(Clone)]
pub enum CustomPropertyList {
    Small(Vec<CustomProperty>),
    Indexed(Box<CustomPropertyIndex>),
}

#[derive(Clone)]
pub struct CustomPropertyIndex {
    entries: Vec<Option<CustomProperty>>,
    positions: hashbrown::HashMap<CssString, usize>,
}

const _: () = assert!(size_of::<CustomPropertyList>() == size_of::<Vec<CustomProperty>>());

impl Default for CustomPropertyList {
    fn default() -> Self {
        Self::Small(Vec::new())
    }
}

impl CustomPropertyList {
    fn len(&self) -> usize {
        match self {
            Self::Small(values) => values.len(),
            Self::Indexed(index) => index.positions.len(),
        }
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn iter(&self) -> impl Iterator<Item = &CustomProperty> {
        let (small, indexed): (&[_], &[_]) = match self {
            Self::Small(values) => (values, &[]),
            Self::Indexed(index) => (&[], &index.entries),
        };
        small.iter().chain(indexed.iter().flatten())
    }

    fn get(&self, name: &CssString) -> Option<&DeclaredProperty> {
        let property = match self {
            Self::Small(values) => values.iter().find(|property| property.name == *name)?,
            Self::Indexed(index) => index.entries[*index.positions.get(name)?].as_ref()?,
        };
        Some(&property.declaration)
    }

    fn heap_bytes(&self) -> usize {
        match self {
            Self::Small(values) => values.capacity().saturating_mul(size_of::<CustomProperty>()),
            Self::Indexed(index) => size_of_val(&**index)
                .saturating_add(index.positions.allocation_size())
                .saturating_add(
                    index
                        .entries
                        .capacity()
                        .saturating_mul(size_of::<Option<CustomProperty>>()),
                ),
        }
    }

    fn unindexed_mut(&mut self) -> &mut Vec<CustomProperty> {
        if let Self::Indexed(index) = self {
            *self = Self::Small(std::mem::take(&mut index.entries).into_iter().flatten().collect());
        }
        let Self::Small(values) = self else { unreachable!() };
        values
    }

    fn ensure_index(&mut self) {
        if let Self::Small(values) = self
            && values.len() >= 64
        {
            let positions = values.iter().enumerate().map(|(i, p)| (p.name.clone(), i)).collect();
            let entries = std::mem::take(values).into_iter().map(Some).collect();
            *self = Self::Indexed(Box::new(CustomPropertyIndex { entries, positions }));
        }
    }

    fn remove(&mut self, name: &CssString) -> bool {
        match self {
            Self::Small(values) => {
                let Some(index) = values.iter().position(|property| &property.name == name) else {
                    return false;
                };
                values.remove(index);
            }
            Self::Indexed(index) => {
                let Some(position) = index.positions.remove(name) else {
                    return false;
                };
                index.entries[position] = None;
                if index.positions.len() <= index.entries.len() / 2 {
                    self.unindexed_mut();
                }
            }
        }
        true
    }

    fn put(&mut self, name: CssString, declaration: DeclaredProperty, parsing: bool) -> bool {
        let existing = match self {
            Self::Small(values) => values.iter_mut().find(|property| property.name == name),
            Self::Indexed(index) => index.positions.get(&name).and_then(|&at| index.entries[at].as_mut()),
        };
        if let Some(property) = existing {
            if !parsing {
                let existing = &mut property.declaration;
                if existing.important == declaration.important && existing.value.as_ref() == declaration.value.as_ref()
                {
                    return false;
                }
                *existing = declaration;
                return true;
            }
            if property.declaration.important && !declaration.important {
                return false;
            }
            self.remove(&name);
        }
        match self {
            Self::Small(values) => values.push(CustomProperty { name, declaration }),
            Self::Indexed(index) => {
                index.positions.insert(name.clone(), index.entries.len());
                index.entries.push(Some(CustomProperty { name, declaration }));
            }
        }
        true
    }
}

#[derive(Clone, Default)]
pub struct DeclarationBlockBuilder {
    pub properties: Vec<DeclaredProperty>,
    pub custom_properties: CustomPropertyList,
}

impl DeclarationBlockBuilder {
    pub fn finish(mut self) -> SharedDeclarationBlock {
        self.finish_and_reuse()
    }

    /// Freezes the declarations into a block, and keeps the memory of the builder for the next one.
    pub(crate) fn finish_and_reuse(&mut self) -> SharedDeclarationBlock {
        let custom_properties = self.custom_properties.unindexed_mut();
        let property_count = u32::try_from(self.properties.len()).expect("declaration block too large");
        let custom_property_count = u32::try_from(custom_properties.len()).expect("declaration block too large");
        let layout = block_layout(self.properties.len(), custom_properties.len());
        // SAFETY: The layout is never zero-sized, and the header and each array element are
        //         written once.
        unsafe {
            let base = alloc(layout.layout);
            if base.is_null() {
                handle_alloc_error(layout.layout);
            }
            let declares_transitions = self
                .properties
                .iter()
                .any(|property| crate::css::property_metadata::property_defines_a_css_transition(property.property_id));
            let reads_attributes = self
                .properties
                .iter()
                .map(|property| &property.value)
                .chain(custom_properties.iter().map(|property| &property.declaration.value))
                .any(|value| crate::css::style::value_reads_attributes(value));
            base.cast::<DeclarationBlockHeader>().write(DeclarationBlockHeader {
                references: AtomicU32::new(1),
                declares_transitions,
                reads_attributes,
                property_count,
                custom_property_count,
                cascade: AtomicPtr::new(std::ptr::null_mut()),
            });
            let values = base.add(layout.values).cast::<StyleValueArc>();
            let names = base.add(layout.names).cast::<CssString>();
            let entries = base.add(layout.entries).cast::<DeclarationEntry>();
            let custom_properties = custom_properties
                .drain(..)
                .map(|property| (Some(property.name), property.declaration));
            let declarations = self
                .properties
                .drain(..)
                .map(|property| (None, property))
                .chain(custom_properties);
            for (index, (name, declaration)) in declarations.enumerate() {
                let operator = declaration_operator(&declaration.value);
                entries.add(index).write(DeclarationEntry::new(
                    declaration.property_id,
                    declaration.important,
                    operator,
                ));
                values.add(index).write(declaration.value);
                if let Some(name) = name {
                    names.add(index - property_count as usize).write(name);
                }
            }
            SharedDeclarationBlock {
                header: NonNull::new_unchecked(base.cast()),
            }
        }
    }

    /// Distinct longhands, as in most lists of presentation attributes, already have their
    /// specified order. Move them into place without expanding them or repeatedly looking
    /// through earlier declarations for duplicates and shorthands pending substitution.
    pub fn from_specified_properties(mut declarations: impl ExactSizeIterator<Item = DeclaredProperty>) -> Self {
        let mut block = Self {
            properties: Vec::with_capacity(declarations.len()),
            ..Self::default()
        };
        let mut seen = [0; PROPERTY_BITSET_WORDS];
        while let Some(declaration) = declarations.next() {
            let id = declaration.property_id;
            if MutableDeclarationBlock::has_bit(&seen, id)
                || property_is_shorthand(id)
                || matches!(&*declaration.value, StyleValueData::Shorthand(_))
            {
                // Expansion can introduce duplicates and pending substitutions. Leave the
                // rest, including this declaration, to the ordinary ordering rules.
                block.append_in_specified_order(declaration);
                for remaining in declarations {
                    block.append_in_specified_order(remaining);
                }
                break;
            }
            MutableDeclarationBlock::set_bit(&mut seen, id);
            block.properties.push(declaration);
        }
        block
    }

    // https://drafts.csswg.org/cssom/#concept-declarations-specified-order
    pub fn append_in_specified_order(&mut self, declaration: DeclaredProperty) {
        // The specified order for declarations is the same as specified, but with shorthand properties expanded into their
        // longhand properties, in canonical order. If a property is specified more than once (after shorthand expansion), only
        // the one with greatest cascading order must be represented, at the same relative position as it was specified.
        expand_shorthands_with(
            declaration.property_id,
            &crate::css::style_value::RetainedStyleValueData::from_arc(declaration.value),
            false,
            &mut |property_id, value, _| {
                self.append_normalized_property(DeclaredProperty {
                    property_id,
                    important: declaration.important,
                    value: value.clone().into_arc(),
                });
            },
        );
    }

    fn append_normalized_property(&mut self, declaration: DeclaredProperty) {
        let property_id = declaration.property_id;
        if let Some(index) = self
            .properties
            .iter()
            .position(|property| property.property_id == property_id)
        {
            if self.properties[index].important && !declaration.important {
                self.drop_shorthands_no_longer_pending_in(property_id);
                return;
            }
            self.properties.remove(index);
        }
        self.properties.push(declaration);
        self.drop_shorthands_no_longer_pending_in(property_id);
    }

    /// AD-HOC: The spec keeps only longhands in a block, where we also keep a shorthand written with an arbitrary
    ///         substitution function, for the longhands pending it to name. That declaration stands for the shorthand
    ///         only while each of its longhands pends it, so a change to `longhand` that ends this drops it.
    fn drop_shorthands_no_longer_pending_in(&mut self, longhand: u16) {
        if property_is_shorthand(longhand)
            || !self
                .properties
                .iter()
                .any(|property| property_is_shorthand(property.property_id))
        {
            return;
        }
        let value = self
            .properties
            .iter()
            .find(|property| property.property_id == longhand)
            .map(|property| property.value.clone());
        self.properties.retain(|property| {
            !property_is_shorthand(property.property_id)
                || !shorthand_has_leaf_longhand(property.property_id, longhand)
                || value
                    .as_deref()
                    .is_some_and(|value| value_pends_shorthand(value, property))
        });
    }

    pub(crate) fn append_block(&mut self, other: &DeclarationBlockHeader) {
        for declaration in other.properties() {
            self.append_normalized_property(declaration.to_declared());
        }
        for property in other.custom_properties().iter() {
            self.append_custom_property(property.name.clone(), property.declaration.to_declared());
        }
    }

    pub(crate) fn append_custom_property(&mut self, name: CssString, declaration: DeclaredProperty) {
        self.custom_properties.ensure_index();
        self.custom_properties.put(name, declaration, true);
    }

    pub fn set_custom_property(&mut self, name: CssString, declaration: DeclaredProperty) {
        self.custom_properties.ensure_index();
        self.custom_properties.put(name, declaration, false);
    }

    /// Sets a CSS declaration, returning the declaration written, if any.
    /// https://drafts.csswg.org/cssom/#set-a-css-declaration
    fn set_declaration(&mut self, declaration: DeclaredProperty, target: Option<usize>) -> Option<&DeclaredProperty> {
        // NB: This follows the suggested algorithm at https://drafts.csswg.org/cssom/#example-a40690cb.
        // 1. If property is a case-sensitive match for a property name of a CSS declaration in declarations, follow these substeps:
        if let Some(index) = target {
            // 1. Let target declaration be such CSS declaration.
            let target_declaration = &self.properties[index];
            // 2. Let needs append be false.
            let mut needs_append = false;
            if index + 1 < self.properties.len()
                && let Some(group) = property_logical_group(declaration.property_id)
            {
                let is_logical = property_is_logical_alias_including_shorthands(declaration.property_id);
                // 3. For each declaration in declarations after target declaration:
                for property in &self.properties[index + 1..] {
                    // 1. If declaration’s property name is not in the same logical property group as property, then continue.
                    if property_logical_group(property.property_id) != Some(group) {
                        continue;
                    }
                    // 2. If declaration’ property name has the same mapping logic as property, then continue.
                    if property_is_logical_alias_including_shorthands(property.property_id) == is_logical {
                        continue;
                    }
                    // 3. Let needs append be true.
                    needs_append = true;
                    // 4. Break.
                    break;
                }
            }
            // 4. If needs append is false, then:
            if !needs_append {
                // 1. Let needs update be false.
                // 2. If target declaration’s value is not equal to component value list, then let needs update be true.
                // 3. If target declaration’s important flag is not equal to whether important flag is set, then let needs update be true.
                let needs_update = target_declaration.value != declaration.value
                    || target_declaration.important != declaration.important;
                // 4. If needs update is false, then return false.
                if !needs_update {
                    return None;
                }
                // 5. Set target declaration’s value to component value list.
                // 6. If important flag is set, then set target declaration’s important flag, otherwise unset it.
                self.properties[index] = declaration;
                // 7. Return true.
                return Some(&self.properties[index]);
            }
            // 5. Otherwise, remove target declaration from declarations.
            self.properties.remove(index);
        }
        // 2. Append a new CSS declaration with property name property, value component value list, and important flag set
        //    if important flag is set to declarations.
        // AD-HOC: A shorthand written with an arbitrary substitution function comes before the longhands pending it,
        //         where it serializes for them.
        if property_is_shorthand(declaration.property_id) {
            let position = self
                .properties
                .iter()
                .position(|property| shorthand_has_leaf_longhand(declaration.property_id, property.property_id))
                .unwrap_or(self.properties.len());
            self.properties.insert(position, declaration);
            Some(&self.properties[position])
        } else {
            self.properties.push(declaration);
            self.properties.last()
        }
    }
}

#[repr(C)]
pub struct FfiDeclaredProperty<'a> {
    pub property_id: u16,
    pub important: bool,
    pub value: *const c_void,
    pub name: FfiUtf16View<'a>,
}

const PROPERTY_BITSET_WORDS: usize = 10;

struct MutableDeclarationBlock {
    builder: DeclarationBlockBuilder,
    present_properties: [u64; PROPERTY_BITSET_WORDS],
    has_shorthand: bool,
    declares_transitions: bool,
    reads_attributes: bool,
}

impl MutableDeclarationBlock {
    fn from_shared(data: &SharedDeclarationBlock) -> Self {
        let builder = data.to_builder();
        let mut present_properties = [0u64; PROPERTY_BITSET_WORDS];
        let mut has_shorthand = false;
        for property in &builder.properties {
            Self::set_bit(&mut present_properties, property.property_id);
            if property_is_shorthand(property.property_id) {
                has_shorthand = true;
            }
        }
        Self {
            builder,
            present_properties,
            has_shorthand,
            declares_transitions: data.declares_transitions(),
            reads_attributes: data.reads_attributes(),
        }
    }

    #[inline]
    fn has_bit(bits: &[u64; PROPERTY_BITSET_WORDS], property_id: u16) -> bool {
        let index = usize::from(property_id) / 64;
        if index >= PROPERTY_BITSET_WORDS {
            return true;
        }
        (bits[index] & (1u64 << (property_id % 64))) != 0
    }

    #[inline]
    fn set_bit(bits: &mut [u64; PROPERTY_BITSET_WORDS], property_id: u16) {
        let index = usize::from(property_id) / 64;
        if index < PROPERTY_BITSET_WORDS {
            bits[index] |= 1u64 << (property_id % 64);
        }
    }

    #[inline]
    fn clear_bit(bits: &mut [u64; PROPERTY_BITSET_WORDS], property_id: u16) {
        let index = usize::from(property_id) / 64;
        if index < PROPERTY_BITSET_WORDS {
            bits[index] &= !(1u64 << (property_id % 64));
        }
    }

    fn rebuild_index(&mut self) {
        self.present_properties = [0u64; PROPERTY_BITSET_WORDS];
        self.has_shorthand = false;
        self.declares_transitions = false;
        self.reads_attributes = false;
        for property in &self.builder.properties {
            Self::set_bit(&mut self.present_properties, property.property_id);
            if property_is_shorthand(property.property_id) {
                self.has_shorthand = true;
            }
            if !self.declares_transitions
                && crate::css::property_metadata::property_defines_a_css_transition(property.property_id)
            {
                self.declares_transitions = true;
            }
            if !self.reads_attributes && crate::css::style::value_reads_attributes(&property.value) {
                self.reads_attributes = true;
            }
        }
        if !self.reads_attributes {
            self.reads_attributes = self
                .builder
                .custom_properties
                .iter()
                .any(|property| crate::css::style::value_reads_attributes(&property.declaration.value));
        }
    }

    fn note_added_declaration(&mut self, property_id: u16, value: &StyleValueArc) {
        if !self.declares_transitions && crate::css::property_metadata::property_defines_a_css_transition(property_id) {
            self.declares_transitions = true;
        }
        if !self.reads_attributes && crate::css::style::value_reads_attributes(value) {
            self.reads_attributes = true;
        }
    }

    fn property_index(&self, property_id: u16) -> Option<usize> {
        if !Self::has_bit(&self.present_properties, property_id) {
            return None;
        }
        self.builder
            .properties
            .iter()
            .position(|property| property.property_id == property_id)
    }

    fn set_declaration(&mut self, declaration: DeclaredProperty) -> bool {
        let property_id = declaration.property_id;
        let target = self.property_index(property_id);
        let Some(changed) = self.builder.set_declaration(declaration, target) else {
            return false;
        };

        Self::set_bit(&mut self.present_properties, property_id);
        if property_is_shorthand(property_id) {
            self.has_shorthand = true;
        }
        if !self.declares_transitions && crate::css::property_metadata::property_defines_a_css_transition(property_id) {
            self.declares_transitions = true;
        }
        if !self.reads_attributes {
            self.reads_attributes = crate::css::style::value_reads_attributes(&changed.value);
        } else if target.is_some() {
            self.reads_attributes = self
                .builder
                .properties
                .iter()
                .any(|property| crate::css::style::value_reads_attributes(&property.value));
        }
        true
    }

    fn append_declaration(&mut self, declaration: DeclaredProperty) {
        let property_id = declaration.property_id;
        self.note_added_declaration(property_id, &declaration.value);
        if Self::has_bit(&self.present_properties, property_id) {
            self.builder
                .properties
                .retain(|existing| existing.property_id != property_id);
        } else {
            Self::set_bit(&mut self.present_properties, property_id);
        }
        if property_is_shorthand(property_id) {
            self.has_shorthand = true;
        }
        self.builder.properties.push(declaration);
        self.drop_shorthands_no_longer_pending_in(property_id);
    }

    fn drop_shorthands_no_longer_pending_in(&mut self, longhand: u16) {
        if !self.has_shorthand || property_is_shorthand(longhand) {
            return;
        }
        let len_before = self.builder.properties.len();
        self.builder.drop_shorthands_no_longer_pending_in(longhand);
        if self.builder.properties.len() != len_before {
            self.rebuild_index();
        }
    }

    fn remove_property(&mut self, property_id: u16) -> bool {
        let Some(index) = self.property_index(property_id) else {
            return false;
        };
        let removed = self.builder.properties.remove(index);
        Self::clear_bit(&mut self.present_properties, property_id);
        if self.has_shorthand {
            if property_is_shorthand(property_id) {
                self.has_shorthand = self
                    .builder
                    .properties
                    .iter()
                    .any(|property| property_is_shorthand(property.property_id));
            } else {
                self.drop_shorthands_no_longer_pending_in(property_id);
            }
        }
        if self.declares_transitions && crate::css::property_metadata::property_defines_a_css_transition(property_id) {
            self.declares_transitions =
                self.builder.properties.iter().any(|property| {
                    crate::css::property_metadata::property_defines_a_css_transition(property.property_id)
                });
        }
        if self.reads_attributes && crate::css::style::value_reads_attributes(&removed.value) {
            self.reads_attributes = self
                .builder
                .properties
                .iter()
                .any(|property| crate::css::style::value_reads_attributes(&property.value));
        }
        true
    }

    fn is_empty(&self) -> bool {
        self.builder.properties.is_empty() && self.builder.custom_properties.is_empty()
    }

    fn heap_bytes(&self) -> usize {
        let mut size = self
            .builder
            .properties
            .capacity()
            .saturating_mul(size_of::<DeclaredProperty>())
            .saturating_add(self.builder.custom_properties.heap_bytes());
        for property in self.builder.custom_properties.iter() {
            size = size.saturating_add(size_of_val(property.name.units()));
        }
        size
    }

    fn finish(self) -> SharedDeclarationBlock {
        self.builder.finish()
    }
}

enum OwnerData {
    Shared(SharedDeclarationBlock),
    Mutable(MutableDeclarationBlock),
}

impl OwnerData {
    fn shared(&mut self) -> SharedDeclarationBlock {
        match self {
            Self::Shared(data) => data.clone(),
            Self::Mutable(_) => {
                let Self::Mutable(mutable) = std::mem::replace(self, Self::Shared(SharedDeclarationBlock::default()))
                else {
                    unreachable!()
                };
                let shared = mutable.finish();
                *self = Self::Shared(shared.clone());
                shared
            }
        }
    }

    fn mutable(&mut self) -> &mut MutableDeclarationBlock {
        if let Self::Shared(data) = self {
            *self = Self::Mutable(MutableDeclarationBlock::from_shared(data));
        }
        let Self::Mutable(mutable) = self else { unreachable!() };
        mutable
    }

    fn is_empty(&self) -> bool {
        match self {
            Self::Shared(data) => data.is_empty(),
            Self::Mutable(mutable) => mutable.is_empty(),
        }
    }

    fn declares_transitions(&self) -> bool {
        match self {
            Self::Shared(data) => data.declares_transitions(),
            Self::Mutable(mutable) => mutable.declares_transitions,
        }
    }

    fn reads_attributes(&self) -> bool {
        match self {
            Self::Shared(data) => data.reads_attributes(),
            Self::Mutable(mutable) => mutable.reads_attributes,
        }
    }

    fn has_custom_properties(&self) -> bool {
        match self {
            Self::Shared(data) => !data.custom_properties().is_empty(),
            Self::Mutable(mutable) => !mutable.builder.custom_properties.is_empty(),
        }
    }

    fn heap_bytes(&self) -> usize {
        match self {
            Self::Shared(data) => data.heap_bytes(),
            Self::Mutable(mutable) => mutable.heap_bytes(),
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    pub static DECLARATION_OWNER_ALLOCATIONS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

enum DeclarationBlockState {
    Immutable(SharedDeclarationBlock),
    Mutable(Rc<RefCell<OwnerData>>),
}

// Native reads use immutable data without an owner allocation. Retaining a live handle
// or editing a block promotes its document-thread owner.
// Shared blocks start independently from the current immutable data.
pub struct DeclarationBlock {
    state: RefCell<DeclarationBlockState>,
}

impl Clone for DeclarationBlock {
    fn clone(&self) -> Self {
        Self {
            state: RefCell::new(DeclarationBlockState::Mutable(self.owner())),
        }
    }
}

impl DeclarationBlock {
    pub fn new(data: SharedDeclarationBlock) -> Self {
        Self {
            state: RefCell::new(DeclarationBlockState::Immutable(data)),
        }
    }

    fn owner(&self) -> Rc<RefCell<OwnerData>> {
        let mut state = self.state.borrow_mut();
        if let DeclarationBlockState::Immutable(data) = &*state {
            #[cfg(any(test, feature = "test-support"))]
            DECLARATION_OWNER_ALLOCATIONS.with(|count| count.set(count.get().checked_add(1).unwrap()));
            *state = DeclarationBlockState::Mutable(Rc::new(RefCell::new(OwnerData::Shared(data.clone()))));
        }
        let DeclarationBlockState::Mutable(owner) = &*state else {
            unreachable!()
        };
        owner.clone()
    }

    pub fn data(&self) -> SharedDeclarationBlock {
        match &*self.state.borrow() {
            DeclarationBlockState::Immutable(data) => data.clone(),
            DeclarationBlockState::Mutable(owner) => owner.borrow_mut().shared(),
        }
    }

    pub fn is_empty(&self) -> bool {
        match &*self.state.borrow() {
            DeclarationBlockState::Immutable(data) => data.is_empty(),
            DeclarationBlockState::Mutable(owner) => owner.borrow().is_empty(),
        }
    }

    pub fn declares_transitions(&self) -> bool {
        match &*self.state.borrow() {
            DeclarationBlockState::Immutable(data) => data.declares_transitions(),
            DeclarationBlockState::Mutable(owner) => owner.borrow().declares_transitions(),
        }
    }

    pub fn reads_attributes(&self) -> bool {
        match &*self.state.borrow() {
            DeclarationBlockState::Immutable(data) => data.reads_attributes(),
            DeclarationBlockState::Mutable(owner) => owner.borrow().reads_attributes(),
        }
    }

    pub fn has_custom_properties(&self) -> bool {
        match &*self.state.borrow() {
            DeclarationBlockState::Immutable(data) => !data.custom_properties().is_empty(),
            DeclarationBlockState::Mutable(owner) => owner.borrow().has_custom_properties(),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn is_immutable(&self) -> bool {
        matches!(&*self.state.borrow(), DeclarationBlockState::Immutable(_))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn shares_owner_with(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.owner(), &other.owner())
    }

    pub fn replace(&self, source: &Self) {
        self.replace_data(source.data());
    }

    fn replace_data(&self, data: SharedDeclarationBlock) {
        *self.owner().borrow_mut() = OwnerData::Shared(data);
    }

    pub fn remove(&self, property_id: u16) -> bool {
        if let DeclarationBlockState::Immutable(data) = &*self.state.borrow()
            && !data
                .properties()
                .iter()
                .any(|property| property.property_id == property_id)
        {
            return false;
        }
        self.mutate_indexed(|data| data.remove_property(property_id))
    }

    fn mutate_indexed(&self, mutation: impl FnOnce(&mut MutableDeclarationBlock) -> bool) -> bool {
        mutation(self.owner().borrow_mut().mutable())
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_declaration_block_is_empty(block: &DeclarationBlock) -> bool {
    block.is_empty()
}

unsafe fn retain_value(value: *const c_void) -> StyleValueArc {
    let value = value.cast::<StyleValueData>();
    assert!(!value.is_null());
    unsafe {
        StyleValueArc::increment_strong_count(value);
        StyleValueArc::from_raw(value)
    }
}

/// # Safety
/// `property.value` must point to a live shared style value.
pub unsafe fn declaration_from_view(property: &FfiDeclaredProperty) -> DeclaredProperty {
    DeclaredProperty {
        property_id: property.property_id,
        important: property.important,
        value: unsafe { retain_value(property.value) },
    }
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn rust_declaration_block_create(
    properties: *const FfiDeclaredProperty,
    property_count: usize,
    custom_properties: *const FfiDeclaredProperty,
    custom_property_count: usize,
) -> *mut DeclarationBlock {
    let mut data = DeclarationBlockBuilder::from_specified_properties(
        (0..property_count).map(|index| unsafe { declaration_from_view(&*properties.add(index)) }),
    );
    for index in 0..custom_property_count {
        let property = unsafe { &*custom_properties.add(index) };
        data.set_custom_property(CssString::from_utf16(&property.name.to_utf16().unwrap()), unsafe {
            declaration_from_view(property)
        });
    }
    Box::into_raw(Box::new(DeclarationBlock::new(data.finish())))
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_declaration_block_share(block: &DeclarationBlock) -> *mut DeclarationBlock {
    Box::into_raw(Box::new(DeclarationBlock::new(block.data())))
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_declaration_block_destroy(block: OwnedBox<DeclarationBlock>) {
    drop(block);
}

/// Visit the declaration itself for a longhand, or the longhands a shorthand expands to in order.
fn for_each_declaration(declaration: DeclaredProperty, mut visit: impl FnMut(DeclaredProperty)) {
    if !property_is_shorthand(declaration.property_id) {
        visit(declaration);
        return;
    }
    let important = declaration.important;
    let value = RetainedStyleValueData::from_arc(declaration.value);
    expand_shorthands_with(declaration.property_id, &value, false, &mut |property_id, value, _| {
        visit(DeclaredProperty {
            property_id,
            important,
            value: value.clone().into_arc(),
        });
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_declaration_block_external_memory_size(block: &DeclarationBlock) -> usize {
    size_of::<DeclarationBlock>().saturating_add(block.cssom_external_memory_size())
}

/// What the CSSOM reads and changes of a block, for libweb_bindings_rust.
impl DeclarationBlock {
    fn set_expanding_shorthands(&self, declaration: DeclaredProperty) -> bool {
        self.mutate_indexed(|data| {
            // 7. Let updated be false.
            let mut updated = false;

            // 8. If property is a shorthand property, then for each longhand property longhand that property maps to,
            //    in canonical order, follow these substeps:
            // 9. Otherwise, let updated be the result of set the CSS declaration property with value component value
            //    list, with the important flag set if priority is not the empty string, and unset otherwise, and with
            //    the list of declarations being the declarations.
            for_each_declaration(declaration, |declaration| {
                let property_id = declaration.property_id;
                // 1. Let longhand result be the result of set the CSS declaration longhand with the appropriate
                //    value(s) from component value list, with the important flag set if priority is not the empty
                //    string, and unset otherwise, and with the list of declarations being the declarations.
                // 2. If longhand result is true, let updated be true.
                if data.set_declaration(declaration) {
                    data.drop_shorthands_no_longer_pending_in(property_id);
                    updated = true;
                }
            });
            updated
        })
    }

    fn append_expanding_shorthands(&self, declaration: DeclaredProperty) {
        self.mutate_indexed(|data| {
            for_each_declaration(declaration, |declaration| data.append_declaration(declaration));
            true
        });
    }

    pub(crate) fn remove_expanding_shorthands(&self, property_id: u16) -> bool {
        // 4. Let removed be false.
        let mut removed = false;

        // 5. If property is a shorthand property, for each longhand property longhand that property maps to:
        if property_is_shorthand(property_id) {
            for &longhand in longhands_for_shorthand(property_id) {
                // 1. If longhand is not a property name of a CSS declaration in the declarations, continue.
                // 2. Remove that CSS declaration and let removed be true.
                removed |= self.remove_expanding_shorthands(longhand);
            }
        }
        // 6. Otherwise, if property is a case-sensitive match for a property name of a CSS declaration in the
        //    declarations, remove that CSS declaration and let removed be true.
        else {
            removed = self.remove(property_id);
        }
        removed
    }

    fn custom_declaration(&self, name: &[u16]) -> Option<(StyleValueArc, bool)> {
        let shared = |data: &SharedDeclarationBlock| {
            let property = data
                .custom_properties()
                .iter()
                .find(|property| property.name.units() == name)?;
            Some((property.declaration.value.clone(), property.declaration.important))
        };
        match &*self.state.borrow() {
            DeclarationBlockState::Immutable(data) => shared(data),
            DeclarationBlockState::Mutable(owner) => match &*owner.borrow() {
                OwnerData::Shared(data) => shared(data),
                OwnerData::Mutable(data) => {
                    let declaration = data.builder.custom_properties.get(&CssString::from_utf16(name))?;
                    Some((declaration.value.clone(), declaration.important))
                }
            },
        }
    }

    fn mutate_custom(&self, mutation: impl FnOnce(&mut MutableDeclarationBlock) -> bool) -> bool {
        let owner = self.owner();
        let mut owner = owner.borrow_mut();
        // Publishing a style freezes its declarations after each edit. Only a second edit can reuse an index.
        if let OwnerData::Mutable(data) = &mut *owner {
            data.builder.custom_properties.ensure_index();
        }
        mutation(owner.mutable())
    }

    fn set_custom(&self, name: &[u16], declaration: DeclaredProperty) -> bool {
        if self.custom_declaration(name).is_some_and(|(value, important)| {
            important == declaration.important && value.as_ref() == declaration.value.as_ref()
        }) {
            return false;
        }
        let name = CssString::from_utf16(name);
        self.mutate_custom(|data| {
            data.note_added_declaration(property_id::CUSTOM, &declaration.value);
            data.builder.custom_properties.put(name, declaration, false)
        })
    }

    pub(crate) fn remove_custom(&self, name: &[u16]) -> bool {
        if self.custom_declaration(name).is_none() {
            return false;
        }
        let name = CssString::from_utf16(name);
        self.mutate_custom(|data| data.builder.custom_properties.remove(&name))
    }

    fn declaration(&self, property_id: u16, name: &[u16]) -> Option<(StyleValueArc, bool)> {
        if property_id == property_id::CUSTOM {
            return self.custom_declaration(name);
        }
        let data = self.data();

        // 1. If property is not a custom property, follow these substeps:
        //    1. Let property be property converted to ASCII lowercase.
        //    2. If property is a shorthand property, then follow these substeps:
        if property_is_shorthand(property_id) {
            //   1. Let list be a new empty array.
            let mut list = Vec::new();
            let mut important = None;

            //   2. For each longhand property longhand that property maps to, in canonical order, follow these
            //      substeps:
            for &longhand in longhands_for_shorthand(property_id) {
                //  1. If longhand is a case-sensitive match for a property name of a CSS declaration in the
                //     declarations, let declaration be that CSS declaration, or null otherwise.
                //  2. If declaration is null, then return the empty string.
                let (value, longhand_important) = self.declaration(longhand, &[])?;

                //  3. Append the declaration to list.
                if important.is_some_and(|important| important != longhand_important) {
                    return None;
                }
                important = Some(longhand_important);
                list.push(RetainedStyleValueData::from_arc(value));
            }

            //   3. If important flags of all declarations in list are same, then return the serialization of list.
            //   4. Return the empty string.
            return Some((shorthand_value_of_longhands(property_id, list)?, important?));
        }

        // 2. If property is a case-sensitive match for a property name of a CSS declaration in the declarations, then
        //    return the result of invoking serialize a CSS value of that declaration.
        // 3. Return the empty string.
        let declaration = data
            .properties()
            .iter()
            .find(|declaration| declaration.property_id == property_id)?;
        Some((declaration.value.clone(), declaration.important))
    }

    pub fn cssom_length(&self) -> usize {
        if let DeclarationBlockState::Mutable(owner) = &*self.state.borrow()
            && let OwnerData::Mutable(data) = &*owner.borrow()
        {
            return data.builder.properties.len() + data.builder.custom_properties.len();
        }
        let data = self.data();
        data.properties().entries().len() + data.custom_properties().len()
    }

    /// The name of the declaration at the index, which counts the custom properties first.
    pub fn cssom_item(&self, index: usize) -> Utf16String {
        let data = self.data();
        let custom_properties = data.custom_properties();
        if let Some(property) = custom_properties.get(index) {
            return Utf16String::from_utf16(property.name.units());
        }
        data.properties()
            .get(index - custom_properties.len())
            .map_or_else(Utf16String::default, |declaration| {
                let name = required_webkit_box_alias(declaration.property_id, declaration.value)
                    .unwrap_or_else(|| property_name(declaration.property_id));
                Utf16String::from_utf8(name)
            })
    }

    /// https://drafts.csswg.org/cssom/#serialize-a-css-declaration-block
    pub fn cssom_serialized(&self) -> Utf16String {
        serialize_a_css_declaration_block(&self.data()).into_utf16_string()
    }

    /// The value of the declaration that getPropertyValue() serializes, and whether it is important.
    pub fn cssom_declaration(&self, property_id: u16, name: &Utf16String) -> Option<(RetainedStyleValueData, bool)> {
        let (value, important) = self.declaration(property_id, &name.to_utf16())?;
        Some((RetainedStyleValueData::from_arc(value), important))
    }

    /// The specified value as read through the requested name in CSSOM and Typed OM.
    pub fn cssom_value(&self, property_id: u16, name: &Utf16String) -> Option<RetainedStyleValueData> {
        let (value, _) = self.cssom_declaration(property_id, name)?;
        // NB: Standard longhands can express the short boxes with -box keywords, but
        //     mask-clip has no standard spelling for text, even in a single layer of a list.
        if let Some(alias) = required_webkit_box_alias(property_id, value.data())
            && !name.as_units().eq_ignore_ascii_case(alias)
        {
            let standard = crate::css::style_compute::compute_legacy_box_names(value.data())?;
            if required_webkit_box_alias(property_id, &standard).is_some() {
                return None;
            }
            return Some(RetainedStyleValueData::from_arc(standard));
        }
        Some(value)
    }

    /// https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-setproperty
    /// Runs steps 7 to 9, and returns whether the declarations were updated.
    pub fn cssom_set(
        &self,
        property_id: u16,
        name: &Utf16String,
        value: RetainedStyleValueData,
        important: bool,
    ) -> bool {
        let value = value.into_arc();
        if property_id != property_id::CUSTOM {
            return self.set_expanding_shorthands(DeclaredProperty {
                property_id,
                important,
                value,
            });
        }
        self.set_custom(
            &name.to_utf16(),
            DeclaredProperty {
                property_id,
                important,
                value,
            },
        )
    }

    /// Appends the declaration, as setting a value through a StylePropertyMap does.
    pub fn cssom_append(&self, property_id: u16, name: &Utf16String, value: RetainedStyleValueData) {
        let declaration = DeclaredProperty {
            property_id,
            important: false,
            value: value.into_arc(),
        };
        if property_id != property_id::CUSTOM {
            self.append_expanding_shorthands(declaration);
            return;
        }
        let name = CssString::from_utf16(&name.to_utf16());
        self.mutate_custom(|data| {
            data.note_added_declaration(property_id, &declaration.value);
            let properties = &mut data.builder.custom_properties;
            properties.remove(&name);
            properties.put(name, declaration, false)
        });
    }

    /// https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-removeproperty
    /// Runs steps 4 to 6, and returns whether a declaration was removed.
    pub fn cssom_remove(&self, property_id: u16, name: &Utf16String) -> bool {
        if property_id == property_id::CUSTOM {
            return self.remove_custom(&name.to_utf16());
        }
        self.remove_expanding_shorthands(property_id)
    }

    pub fn cssom_clear(&self) {
        self.replace_data(SharedDeclarationBlock::default());
    }

    /// How much memory the declarations take beside the block itself.
    pub fn cssom_external_memory_size(&self) -> usize {
        match &*self.state.borrow() {
            DeclarationBlockState::Immutable(data) => data.heap_bytes(),
            DeclarationBlockState::Mutable(owner) => size_of::<OwnerData>().saturating_add(owner.borrow().heap_bytes()),
        }
    }

    /// Takes the declarations of `source` as they are, sharing them until either side changes.
    pub fn cssom_replace(&self, source: &Self) {
        self.replace(source);
    }

    /// Sets each of the declarations of `source`, and returns whether the declarations were updated.
    pub fn cssom_set_all(&self, source: &Self) -> bool {
        let source = source.data();
        let mut updated = false;
        for property in source.properties() {
            updated |= self.cssom_set(
                property.property_id,
                &Utf16String::default(),
                RetainedStyleValueData::from_arc(property.value.clone()),
                property.important,
            );
        }
        for property in source.custom_properties().iter() {
            updated |= self.cssom_set(
                property_id::CUSTOM,
                &Utf16String::from_utf16(property.name.units()),
                RetainedStyleValueData::from_arc(property.declaration.value.clone()),
                property.declaration.important,
            );
        }
        updated
    }

    /// Empties the declarations, and inserts those that `text` parses as.
    pub fn cssom_set_text(&self, text: &Utf16String, context: CssomDeclarationContext, in_quirks_mode: bool) {
        self.cssom_clear();
        if text.is_empty() {
            return;
        }
        let random_function_index = RandomFunctionIndex::default();
        let parse_context = ParseContext {
            in_quirks_mode,
            random_function_index: Some(&random_function_index),
            ..ParseContext::default()
        };
        // NB: The declarations of an @position-try rule only accept some properties, which its rule context filters for.
        let rule_context = match context {
            CssomDeclarationContext::Style => RuleContext::Style,
            CssomDeclarationContext::PositionTry => RuleContext::AtPositionTry,
        };
        self.replace_data(parse_declaration_block_contents(
            text.as_units().into(),
            vec![rule_context],
            &parse_context,
        ));
    }
}

/// What the declarations of a CSSStyleDeclaration are parsed for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CssomDeclarationContext {
    Style,
    PositionTry,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::parser::syntax_parser::{Nested, RuleContext, parse_shared_block, parse_shared_stylesheet};
    use crate::css::parser::value_parser::ParseContext;
    use crate::css::property_metadata::property_id;
    use crate::css::serialize::serialize_style_value_to_utf16;

    fn parsed_declarations(text: &str) -> SharedDeclarationBlock {
        let units: Vec<_> = format!(".target {{ {text} }}").encode_utf16().collect();
        let input = crate::css::css_tokenizer::TokenizerInput::Utf16(&units);
        // All context fields are booleans, integers, or nullable pointers.
        let context = ParseContext::default();
        let parse = parse_shared_stylesheet(input, Some(&context));
        let rules = crate::css::rule::NativeRuleList::from_parsed(parse);
        let rule = &rules.rule_at(0);
        rule.cascade_declarations().unwrap()
    }

    #[test]
    fn custom_property_edits_only_index_a_block_that_stays_editable() {
        let text: String = (0..128).map(|i| format!("--p{i}:1;")).collect();
        let snapshot = parsed_declarations(&text);
        let block = DeclarationBlock::new(snapshot.clone());
        let first = snapshot.custom_properties().get(0).unwrap();
        assert!(!block.set_custom(first.name.units(), first.declaration.to_declared()));
        assert!(block.is_immutable());
        let owner = block.owner();
        for i in 0..32 {
            let name = snapshot.custom_properties().get(i).unwrap().name;
            assert!(block.declaration(property_id::CUSTOM, name.units()).is_some());
            assert!(block.remove_custom(name.units()));
            assert_eq!(block.cssom_length(), 127 - i);
            let owner = owner.borrow();
            let OwnerData::Mutable(data) = &*owner else {
                panic!("a lookup froze the block")
            };
            let list = &data.builder.custom_properties;
            assert_eq!(matches!(list, CustomPropertyList::Indexed(_)), i > 0);
            assert_eq!(list.iter().count(), 127 - i);
        }
        assert_eq!(block.data().custom_properties().len(), 96);
        assert_eq!(snapshot.custom_properties().len(), 128);
    }

    fn declaration_at(block: &DeclarationBlock, index: usize) -> DeclaredProperty {
        let data = block.data();
        let declaration = data.properties().get(index).unwrap();
        DeclaredProperty {
            property_id: declaration.property_id,
            important: declaration.important,
            value: declaration.value.clone(),
        }
    }

    #[test]
    fn specified_properties_keep_order_and_importance_after_distinct_longhands() {
        let hint = |property_id, important| DeclaredProperty {
            property_id,
            important,
            value: crate::css::style_value::shared_style_value(StyleValueData::Keyword {
                keyword: crate::css::style_compute::keyword::INHERIT,
            }),
        };
        let width = hint(property_id::WIDTH, false);
        let height = hint(property_id::HEIGHT, false);
        let margin = hint(property_id::MARGIN_TOP, true);
        let distinct = DeclarationBlockBuilder::from_specified_properties(
            [width.clone(), height.clone(), margin.clone()].into_iter(),
        );
        assert_eq!(distinct.properties.len(), 3);
        assert_eq!(distinct.properties[0].property_id, property_id::WIDTH);
        assert_eq!(distinct.properties[1].property_id, property_id::HEIGHT);
        assert_eq!(distinct.properties[2].property_id, property_id::MARGIN_TOP);
        assert!(distinct.properties[2].important);

        let repeated = DeclarationBlockBuilder::from_specified_properties(
            [width.clone(), height, hint(property_id::WIDTH, true), width].into_iter(),
        );
        assert_eq!(repeated.properties.len(), 2);
        assert_eq!(repeated.properties[0].property_id, property_id::HEIGHT);
        assert_eq!(repeated.properties[1].property_id, property_id::WIDTH);
        assert!(repeated.properties[1].important);

        let shorthand =
            DeclarationBlockBuilder::from_specified_properties([margin, hint(property_id::MARGIN, false)].into_iter());
        assert_eq!(shorthand.properties.len(), 4);
        assert_eq!(shorthand.properties[0].property_id, property_id::MARGIN_TOP);
        assert!(shorthand.properties[0].important);
    }

    #[test]
    fn declaration_snapshots_can_be_forked_and_mutated_on_a_worker() {
        let data = parsed_declarations("width: 13px; --色: green");
        let snapshot = data.clone();
        std::thread::spawn(move || {
            let block = DeclarationBlock::new(data);
            let mut declaration = declaration_at(&block, 0);
            declaration.important = true;
            assert!(block.set_expanding_shorthands(declaration));
            let name = block.data().custom_properties().get(0).unwrap().name.clone();
            assert!(block.remove_custom(name.units()));
            assert!(block.data().properties().get(0).unwrap().important);
            assert!(block.data().custom_properties().is_empty());
            assert_eq!(crate::css::ffi_stats::CPP_CALLBACK_COUNT.get(), 0);
        })
        .join()
        .unwrap();
        assert!(!snapshot.properties().get(0).unwrap().important);
        assert_eq!(snapshot.custom_properties().len(), 1);
    }

    fn value_text(block: &DeclarationBlock, index: usize) -> String {
        let value = RetainedStyleValueData::from_arc(block.data().properties().get(index).unwrap().value.clone());
        String::from_utf16(&value.serialize(0).to_utf16()).unwrap()
    }

    fn property_ids(block: &DeclarationBlock) -> Vec<u16> {
        let data = block.data();
        data.properties()
            .into_iter()
            .map(|property| property.property_id)
            .collect()
    }

    fn set(block: &DeclarationBlock, property_id: u16, value: &DeclaredProperty) -> bool {
        block.set_expanding_shorthands(DeclaredProperty {
            property_id,
            important: false,
            value: value.value.clone(),
        })
    }

    #[test]
    fn setting_a_declaration_keeps_its_place_and_leaves_shared_blocks_alone() {
        let block = DeclarationBlock::new(parsed_declarations("margin: 2px !important; width: 3px"));
        let shared = DeclarationBlock::new(block.data());
        let width = declaration_at(&block, 4);
        assert!(set(&block, property_id::MARGIN_LEFT, &width));
        assert!(!set(&block, property_id::MARGIN_LEFT, &width));
        assert_eq!(value_text(&block, 3), "3px");
        assert!(shared.data().properties().get(3).unwrap().important);
        assert_eq!(value_text(&shared, 3), "2px");

        // A declaration of the same logical property group after it makes a set declaration move behind it.
        let logical = DeclarationBlock::new(parsed_declarations("margin-left: 1px; margin-inline-start: 2px"));
        let margin_left = declaration_at(&logical, 0);
        assert!(set(&logical, property_id::MARGIN_LEFT, &margin_left));
        assert_eq!(
            property_ids(&logical),
            [property_id::MARGIN_INLINE_START, property_id::MARGIN_LEFT]
        );
    }

    #[test]
    fn removing_a_declaration_leaves_shared_blocks_alone() {
        let block = DeclarationBlock::new(parsed_declarations("margin: 2px; margin-left: 7px"));
        let shared = DeclarationBlock::new(block.data());
        assert!(block.remove_expanding_shorthands(property_id::MARGIN_LEFT));
        assert_eq!(block.data().properties().len(), 3);
        assert_eq!(shared.data().properties().len(), 4);
        assert!(
            shared
                .data()
                .properties()
                .into_iter()
                .any(|property| property.property_id == property_id::MARGIN_LEFT)
        );
    }

    #[test]
    fn retained_blocks_observe_mutations_and_replacement() {
        let block = DeclarationBlock::new(parsed_declarations("width: 13px; --色: green"));
        let retained = block.clone();
        let shared = DeclarationBlock::new(block.data());
        assert!(retained.shares_owner_with(&block));
        assert!(!shared.shares_owner_with(&block));
        assert_eq!(retained.data().properties().len(), 1);
        assert_eq!(retained.data().custom_properties().len(), 1);
        let width = declaration_at(&retained, 0);
        assert!(!set(&block, property_id::WIDTH, &width));

        assert!(block.remove_expanding_shorthands(property_id::WIDTH));
        assert!(retained.data().properties().is_empty());
        assert_eq!(shared.data().properties().len(), 1);
        assert!(!block.remove_expanding_shorthands(property_id::WIDTH));

        retained.replace(&DeclarationBlock::new(parsed_declarations("height: 7px; --色: blue")));
        assert_eq!(property_ids(&block), [property_id::HEIGHT]);
        let custom_value = |block: &DeclarationBlock| {
            let name = Utf16String::from_utf16(&"--色".encode_utf16().collect::<Vec<_>>());
            let (value, _) = block.cssom_declaration(property_id::CUSTOM, &name).unwrap();
            String::from_utf16(&value.serialize(0).to_utf16()).unwrap()
        };
        assert_eq!(custom_value(&block), "blue");
        assert_eq!(custom_value(&shared), "green");

        // Releasing the original handle must not detach or destroy the retained owner.
        drop(block);
        assert_eq!(property_ids(&retained), [property_id::HEIGHT]);
    }

    fn block_of(source: &str) -> SharedDeclarationBlock {
        let units: Vec<_> = source.encode_utf16().collect();
        parse_shared_block(
            crate::css::css_tokenizer::TokenizerInput::Utf16(&units),
            vec![RuleContext::Style],
            Nested::No,
            Some(&ParseContext::default()),
            false,
        )
        .block_declarations()
    }

    /// The property, its importance and its value for each declaration of the block, and the name and value of each
    /// custom property.
    #[expect(clippy::type_complexity)]
    fn described(block: &SharedDeclarationBlock) -> (Vec<(u16, bool, String)>, Vec<(String, String)>) {
        let text = |value: &StyleValueArc| String::from_utf16_lossy(&serialize_style_value_to_utf16(value));
        (
            block
                .properties()
                .iter()
                .map(|declaration| (declaration.property_id, declaration.important, text(declaration.value)))
                .collect(),
            block
                .custom_properties()
                .iter()
                .map(|property| {
                    (
                        String::from_utf16_lossy(property.name.units()),
                        text(property.declaration.value),
                    )
                })
                .collect(),
        )
    }

    #[test]
    fn parsed_blocks_keep_declarations_in_specified_order() {
        let block = block_of(
            "margin: 2px !important; margin-left: 5px; width: 1px; width: 3px; --色: first; --other: second; --色: last",
        );
        let (properties, custom_properties) = described(&block);
        let two_pixels = |property| (property, true, "2px".to_string());
        assert_eq!(
            properties,
            [
                two_pixels(property_id::MARGIN_TOP),
                two_pixels(property_id::MARGIN_RIGHT),
                two_pixels(property_id::MARGIN_BOTTOM),
                two_pixels(property_id::MARGIN_LEFT),
                (property_id::WIDTH, false, "3px".to_string()),
            ]
        );
        assert_eq!(
            custom_properties,
            [("--other", "second"), ("--色", "last")].map(|(name, value)| (name.to_string(), value.to_string()))
        );
    }

    #[test]
    fn parsed_blocks_merge_declaration_lists_without_expanding_again() {
        let block = block_of(
            "margin: var(--gap); color: red !important; --色: first; @media all { width: 999px; } margin-left: 7px; \
             color: blue; --色: last",
        );
        let (properties, custom_properties) = described(&block);
        // NB: margin-left no longer pends the margin shorthand, so the block drops that declaration.
        assert_eq!(
            properties
                .iter()
                .map(|(property, important, _)| (*property, *important))
                .collect::<Vec<_>>(),
            [
                (property_id::MARGIN_TOP, false),
                (property_id::MARGIN_RIGHT, false),
                (property_id::MARGIN_BOTTOM, false),
                (property_id::COLOR, true),
                (property_id::MARGIN_LEFT, false),
            ]
        );
        assert_eq!(properties[4].2, "7px");
        assert_eq!(custom_properties, [("--色".to_string(), "last".to_string())]);

        assert!(described(&block_of("@media all { width: 999px; }")).0.is_empty());
        assert!(described(&block_of("")).0.is_empty());
    }

    #[test]
    fn native_nested_declarations_promote_only_for_live_handles_or_edits() {
        let units: Vec<_> = ".親 { .子 {} width: 13px; --幅: 19px; }".encode_utf16().collect();
        let input = crate::css::css_tokenizer::TokenizerInput::Utf16(&units);
        // All context fields are booleans, integers, or nullable pointers.
        let context = ParseContext::default();
        let parse = parse_shared_stylesheet(input, Some(&context));
        let rules = crate::css::rule::NativeRuleList::from_parsed(parse);
        let rule = rules.rule_at(0);
        let nested = rule.child_rules().unwrap().rule_at(1);
        let block = nested.declaration_block().unwrap();
        let snapshot = nested.cascade_declarations().unwrap();
        let borrowed = block.data();
        assert_eq!(borrowed.properties().len(), 1);
        assert_eq!(borrowed.custom_properties().len(), 1);
        assert!(!rust_declaration_block_is_empty(block));
        assert!(block.cssom_external_memory_size() > 0);
        let fork = unsafe { Box::from_raw(rust_declaration_block_share(block)) };
        assert!(!fork.remove_expanding_shorthands(property_id::HEIGHT));
        assert!(matches!(*block.state.borrow(), DeclarationBlockState::Immutable(_)));
        assert!(matches!(*fork.state.borrow(), DeclarationBlockState::Immutable(_)));
        assert!(SharedDeclarationBlock::ptr_eq(&snapshot, &fork.data()));

        let retained = block.clone();
        assert!(Rc::ptr_eq(&block.owner(), &retained.owner()));
        assert!(retained.remove_expanding_shorthands(property_id::WIDTH));
        assert!(block.data().properties().is_empty());
        // A different handle's mutation cannot invalidate a pinned snapshot.
        assert_eq!(borrowed.properties().get(0).unwrap().property_id, property_id::WIDTH);
        assert_eq!(
            borrowed.custom_properties().get(0).unwrap().name.units(),
            "--幅".encode_utf16().collect::<Vec<_>>()
        );
        assert_eq!(fork.data().properties().len(), 1);
        retained.replace(&fork);
        assert_eq!(block.data().properties().len(), 1);
        assert!(matches!(*fork.state.borrow(), DeclarationBlockState::Immutable(_)));
        drop((nested, rule, rules));
        assert!(fork.remove_expanding_shorthands(property_id::WIDTH));
        assert!(matches!(*fork.state.borrow(), DeclarationBlockState::Mutable(_)));
        assert!(fork.data().properties().is_empty());
        assert_eq!(retained.data().properties().len(), 1);
        assert_eq!(snapshot.properties().len(), 1);
        drop(retained);
        drop(borrowed);
        assert_eq!(snapshot.reference_count(), 1);
        drop(snapshot);
    }
    #[test]
    fn font_synthesis_expands_existing_position_for_ordinary_values() {
        use crate::css::css_enums::keyword;
        let mut observed = Vec::new();
        for source in ["none", "weight", "style", "small-caps", "weight style small-caps"] {
            let data = parsed_declarations(&format!("font-synthesis-position: auto; font-synthesis: {source}"));
            let position = data
                .properties()
                .iter()
                .find(|property| property.property_id == property_id::FONT_SYNTHESIS_POSITION)
                .unwrap();
            let StyleValueData::Keyword { keyword: value } = position.value.as_ref() else {
                panic!("keyword expected")
            };
            observed.push((source, keyword::NAMES[*value as usize]));
        }
        assert_eq!(
            observed,
            vec![
                ("none", "none"),
                ("weight", "none"),
                ("style", "none"),
                ("small-caps", "none"),
                ("weight style small-caps", "none")
            ]
        );
    }

    #[test]
    fn font_synthesis_stylesheet_importance_covers_position() {
        use crate::css::css_enums::keyword;
        let kept = parsed_declarations("font-synthesis-position: auto !important; font-synthesis: none");
        let position = kept
            .properties()
            .iter()
            .find(|property| property.property_id == property_id::FONT_SYNTHESIS_POSITION)
            .unwrap();
        assert!(position.important);
        assert!(
            matches!(position.value.as_ref(), StyleValueData::Keyword { keyword: value } if *value == keyword::AUTO)
        );
        let changed =
            parsed_declarations("font-synthesis-position: auto !important; font-synthesis: weight !important");
        assert_eq!(changed.properties().len(), 4);
        for property in changed.properties() {
            assert!(property.important);
        }
        let position = changed
            .properties()
            .iter()
            .find(|property| property.property_id == property_id::FONT_SYNTHESIS_POSITION)
            .unwrap();
        assert!(
            matches!(position.value.as_ref(), StyleValueData::Keyword { keyword: value } if *value == keyword::NONE)
        );
    }

    #[test]
    fn font_synthesis_css_wide_and_pending_substitutions_cover_all_four() {
        use crate::css::css_enums::keyword;
        for (source, expected) in [
            ("initial", keyword::INITIAL),
            ("inherit", keyword::INHERIT),
            ("unset", keyword::UNSET),
            ("revert", keyword::REVERT),
            ("revert-layer", keyword::REVERT_LAYER),
            ("revert-rule", keyword::REVERT_RULE),
        ] {
            let data = parsed_declarations(&format!("font-synthesis: {source} !important"));
            assert_eq!(data.properties().len(), 4, "{source}");
            assert!(
                data.properties()
                    .iter()
                    .any(|property| property.property_id == property_id::FONT_SYNTHESIS_POSITION)
            );
            for property in data.properties() {
                assert!(property.important);
                assert!(matches!(property.value.as_ref(), StyleValueData::Keyword { keyword } if *keyword == expected));
            }
        }
        let pending = parsed_declarations("font-synthesis: var(--s)");
        assert_eq!(pending.properties().len(), 5);
        assert_eq!(
            pending.properties().get(0).unwrap().property_id,
            property_id::FONT_SYNTHESIS
        );
        assert!(
            pending
                .properties()
                .iter()
                .skip(1)
                .any(|property| property.property_id == property_id::FONT_SYNTHESIS_POSITION)
        );
        assert!(
            pending
                .properties()
                .iter()
                .skip(1)
                .all(|property| matches!(property.value.as_ref(), StyleValueData::PendingSubstitution { .. }))
        );
    }
}
